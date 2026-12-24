//! Session links and participation in Work Queue items.
use super::*;

impl Writer {
    /// Adding a link only changes this item. Other links stay until explicitly removed.
    pub(in crate::queue::items) fn link_session(
        &self,
        row: &mut Value,
        session: &str,
        now: i64,
    ) -> bool {
        let mut sessions = store::array(row.get("sessions")).to_vec();
        if sessions.iter().any(|entry| entry["session"] == session) {
            return false;
        }
        // (Not on it until it says so or was started for it, whatever its history says, #812.)
        let mut link = json!({"session":session,"since":now,"onIt":false});
        if let Some(computer) = self.session_computer(session) {
            link["computer"] = computer.into();
        }
        sessions.push(link);
        row["sessions"] = sessions.into();
        true
    }

    pub(super) fn here_computer(&self) -> Value {
        json!(self.peers.view().roster.here.map(|key| kuvo_wire::keys::encode(&key)))
    }

    pub(super) fn turn_from_owner(&self, session: &str, computer: &Value) -> bool {
        self.owners.scope(session, None).is_ok_and(|scope| {
            !scope.held && scope.owner.is_none_or(|owner| {
                let owner = if owner.local { scope.here } else { owner.key };
                json!(owner.map(|key| kuvo_wire::keys::encode(&key))) == *computer
            })
        })
    }

    /// The computer a conversation is on, by key: links name it with the conversation (#5340).
    pub(in crate::queue::items) fn session_computer(&self, session: &str) -> Option<String> {
        let sent = self.session_computers.lock().unwrap_or_else(|error| error.into_inner()).get(session).cloned();
        if sent.is_some() {
            return sent;
        }
        let scope = self.owners.scope(session, None).ok()?;
        let key = match scope.owner {
            Some(owner) if !owner.local => owner.key?,
            _ => scope.here?,
        };
        Some(kuvo_wire::keys::encode(&key))
    }
}

pub(in crate::queue::items) fn last_word<'a>(row: &'a Value, session: &str) -> Option<&'a str> {
    for event in store::array(row.get("events")).iter().rev() {
        let kind = event["kind"].as_str();
        if kind == Some("done") {
            break;
        }
        if matches!(kind, Some("started" | "stopped"))
            && event["session"]
                .as_str()
                .or_else(|| event["by"]["session"].as_str())
                == Some(session)
        {
            return kind;
        }
    }
    None
}

pub(super) fn named_sessions(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .map_or(std::slice::from_ref(value), Vec::as_slice)
        .iter()
        .filter_map(Value::as_str)
        .filter(|name| store::session_id(name))
}

/// Decide the status once, after removing every requested link and its questions.
/// Only an explicit unlink can undo an automatic move to In progress.
pub(super) fn unlink_sessions(
    owner: &str,
    row: &mut Value,
    args: &Value,
    who: &Value,
    now: i64,
    all: &[Arc<Item>],
    live_work: impl FnOnce(&Item) -> bool,
) {
    if args["working"] != false && args.get("unlink").is_none() {
        return;
    }
    let mut asking = store::array(row.get("needsYouAutomatically")).to_vec();
    let questions_before = asking.len();
    let mut remove = |session: &str| {
        let Some(links) = row.get_mut("sessions").and_then(Value::as_array_mut) else { return false };
        let count = links.len();
        links.retain(|link| link["session"] != session);
        if links.len() == count {
            return false;
        }
        asking.retain(|id| id != session);
        if last_word(row, session) == Some("started") {
            let mut stop = json!({"at":now,"by":who,"kind":"stopped"});
            if who["session"] != session {
                stop["session"] = session.into();
            }
            append_event(row, stop);
        }
        true
    };
    if args["working"] == false && let Some(session) = who["session"].as_str() {
        remove(session);
    }
    let mut unlinked = false;
    for session in named_sessions(&args["unlink"]) {
        unlinked |= remove(session);
    }
    if !asking.is_empty() {
        if asking.len() != questions_before {
            row["needsYouAutomatically"] = asking.into();
        }
        return;
    }
    if questions_before != 0 {
        row.as_object_mut().expect("queue item").remove("needsYouAutomatically");
    }
    let released = questions_before != 0 && row["status"] == "needs-you";
    if !released && !(unlinked && row["status"] == "in-progress") {
        return;
    }

    let item = Item::read(owner, row).expect("unlinked item");
    let previous = previous_status(&item);
    let target = match previous {
        Some(status) if unlinked && !recorded_work(&item, None) && !live_work(&item) => status,
        _ if released => "in-progress",
        _ => return,
    };
    row["status"] = target.into();
    row["order"] = json!(place(all, Some(&item.id), target, false));
    append_event(row, json!({"at":now,"by":who,"kind":"moved","from":item.status,"to":target}));
    if previous.is_some() {
        row["automaticProgress"]["lastMove"] = json!({
            "at":now,"session":who["session"],"from":item.status,"to":target
        });
    }
}

/// The item a session started with a tool is for, linked before the session sees its task: the one
/// the call names (`item`), else the first its task mentions. Nothing where it's closed, gone, or
/// can't be changed here.
#[derive(Clone)]
pub struct StartLink(
    pub(super) Writer,
    // A main's acknowledged link may precede our read copy reaching us.
    // Remember only the item IDs of starts made here until their first idle.
    Arc<std::sync::Mutex<std::collections::HashMap<String, HashSet<String>>>>,
);

/// Whether the person wrote this open task, all of it, and it's this bot's.
fn given(item: &Item, session: &str, bot: &str) -> bool {
    let mine = match item.saved.get("assignee") {
        Some(who) if !who.is_null() => who["kind"] == "bot" && who["id"] == bot,
        _ => item.owner == session,
    };
    // append_event retains only the last 50 changes. With incomplete
    // history the current text alone cannot establish who supplied it.
    mine && !item.waiting && item.removed.is_none() && !status::closed(&item.status)
        && item.saved.get("created").is_some_and(|created| created["by"]["user"] == true)
        && item.events.len() < 50
        && !item.events.iter().any(|event| event["kind"] == "edited" && event["by"]["user"] != true
            && event["fields"].as_array().is_none_or(|fields| fields.iter()
                .any(|field| matches!(field.as_str(), Some("title" | "body" | "assignee")))))
}

fn assigned(item: &Item, session: &str, bot: &str, words: &str, target: Option<&str>) -> bool {
    given(item, session, bot)
        && !words.is_empty() && (item.title.trim() == words || item.body.trim() == words)
        && target.is_none_or(|id| item.sessions.iter().any(|link| link["session"] == id))
}

/// Whether the person took this task back from who it was assigned to: closed, deleted, given to
/// someone else or worded anew by them. An agent's own change to it says nothing of the person.
fn taken_back(item: &Item, session: &str, bot: &str, words: &str) -> bool {
    let persons = |is: &dyn Fn(&Value) -> bool| item.events.iter().rev().find(|e| is(e)).is_some_and(|e| e["by"]["user"] == true);
    let edits = |event: &Value, names: &[&str]| {
        event["kind"] == "edited"
            && event["fields"].as_array().into_iter().flatten().any(|f| f.as_str().is_some_and(|f| names.contains(&f)))
    };
    let elsewhere = match item.saved.get("assignee") {
        Some(who) if !who.is_null() => who["kind"] != "bot" || who["id"] != bot,
        _ => item.owner != session,
    };
    item.removed.is_some() && persons(&|e| e["kind"] == "deleted")
        || status::closed(&item.status)
            && persons(&|e| e["kind"] == "done" || e["kind"] == "moved" && e["from"] != e["to"])
        || elsewhere && persons(&|e| e["kind"] == "handed" || edits(e, &["assignee"]))
        || !item.title.contains(words) && !item.body.contains(words) && persons(&|e| edits(e, &["title", "body"]))
}

impl StartLink {
    pub(super) fn new(writer: Writer) -> Self {
        Self(writer, Default::default())
    }

    /// Pin a visible number to its stable ID once. Later note delivery uses
    /// the ID even if the displayed number changes while the group chat is open.
    pub(crate) fn group_chat_item(&self, session: &str, number: u64) -> crate::group_chats::Reply<crate::group_chats::ItemLink> {
        use crate::group_chats::{ItemLink, GroupChatError};
        let writer = &self.0;
        let pending = || GroupChatError::Unavailable("The Work Queue isn’t ready yet.".into());
        writer.store.check_ready().map_err(|_| pending())?;
        writer.admit(session).map_err(|_| pending())?;
        let all = writer.store.items().map_err(|_| pending())?;
        let item = writer.refs.parse(&number.to_string())
            .and_then(|key| writer.refs.find(&all, &key))
            .filter(|item| item.removed.is_none())
            .ok_or(GroupChatError::Missing)?;
        Ok(ItemLink { id: item.id.clone(), number })
    }

    /// An assignment is independent evidence only for its actual work.
    /// A session link, note, suggested assignee or an agent writing a new
    /// task during this turn cannot supply the user's authorization.
    pub(crate) async fn assigned_task(
        &self, session: &str, bot: &str, reference: Option<&str>, words: &str, target: Option<&str>,
    ) -> Option<String> {
        let writer = self.0.clone();
        writer.store.check_ready().ok()?;
        let (session, bot, reference, words, target) = (
            session.to_owned(), bot.to_owned(), reference.map(str::to_owned),
            words.trim().to_owned(), target.map(str::to_owned),
        );
        tokio::task::spawn_blocking(move || {
            let all = writer.store.items().ok()?;
            let named = match &reference {
                Some(name) => Some(writer.refs.find(&all, &writer.refs.parse(name)?)?.id.as_str()),
                None => None,
            };
            let mut matches = all.iter().filter(|item| {
                named.is_none_or(|id| item.id == id)
                    && assigned(item, &session, &bot, &words, target.as_deref())
            });
            let item = matches.next()?;
            if matches.next().is_some() || writer.admit(&session).is_err() { return None; }
            Some(item.id.clone())
        }).await.ok()?
    }

    /// The ID and the words of a task the person gave this bot.
    pub(crate) async fn given_words(&self, session: &str, bot: &str, number: u64) -> Option<(String, String)> {
        let writer = self.0.clone();
        writer.store.check_ready().ok()?;
        let (session, bot) = (session.to_owned(), bot.to_owned());
        tokio::task::spawn_blocking(move || {
            let all = writer.store.items().ok()?;
            let item = writer.refs.find(&all, &writer.refs.parse(&number.to_string())?)?;
            (given(item, &session, &bot) && writer.admit(&session).is_ok())
                .then(|| (item.id.clone(), format!("{}\n\n{}", item.title.trim(), item.body.trim()).trim().to_owned()))
        })
        .await
        .ok()?
    }

    /// See `taken_back`. An item that isn't known here says nothing.
    pub(crate) async fn taken_back(&self, id: &str, session: &str, bot: &str, words: &str) -> bool {
        let writer = self.0.clone();
        let (id, session, bot, words) = (id.to_owned(), session.to_owned(), bot.to_owned(), words.trim().to_owned());
        tokio::task::spawn_blocking(move || {
            writer.store.check_ready().is_ok()
                && writer.store.items().is_ok_and(|all| {
                    all.iter().find(|item| item.id == id).is_some_and(|item| taken_back(item, &session, &bot, &words))
                })
        })
        .await
        .unwrap_or(false)
    }

    pub async fn link(&self, item: Option<&Value>, task: &str, starter: Value, session: &str) {
        let writer = self.0.clone();
        let reference = match item.filter(|item| !item.is_null()) {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Number(number)) => number.to_string(),
            Some(_) => return,
            None => match writer.refs.mentions.find_in_task(task).first() {
                Some(mention) => mention.number.to_string(),
                None => return,
            },
        };
        if writer.store.wait_ready().await.is_err() { return; }
        if writer.link_on_main(item, task, &starter, session).await {
            if let Ok(Some(id)) = writer.item_id(Some(&reference)).await {
                self.1.lock().unwrap_or_else(|error| error.into_inner())
                    .entry(session.to_owned()).or_default().insert(id);
            }
            self.start_if_running(session).await;
            return;
        }
        let Ok(guard) = writer.lock().await else {
            return;
        };
        let session_id = session.to_owned();
        let _ = tokio::task::spawn_blocking(move || {
            let session = session_id;
            let _guard = guard;
            let now = kuvo_store::now_ms();
            let (all, compaction) = writer.changes(now)?;
            let found = writer.refs.parse(&reference).and_then(|parsed| {
                let open = |item: &&Item| item.removed.is_none() && !status::closed(&item.status);
                writer.refs.named(&all, &parsed).find(open).cloned()
            });
            if let Some(item) = found
                && writer.admit(&item.owner).is_ok()
            {
                let mut row = Value::Object((*item.saved).clone());
                if !writer.link_session(&mut row, &session, now) {
                    return compaction.finish(&writer, now);
                }
                mark_on_it(&mut row, &session);
                append_event(
                    &mut row,
                    json!({"at":now,"by":starter,"kind":"linked","to":session}),
                );
                row["updated"] = json!({"at":now,"by":starter});
                let updated = Item::read(&item.owner, &row).expect("linked queue item");
                writer.replace_item(&item, updated)?;
            }
            compaction.finish(&writer, now)
        })
        .await;
        self.start_if_running(session).await;
    }

    async fn start_if_running(&self, session: &str) {
        if self.0.engine.session_running(session) {
            let catalog = self.0.sessions.catalog();
            self.session_activity(session, catalog.title(session).unwrap_or(session), Activity::Started).await;
        }
    }
}

/// Lifecycle changes are conditional on the authoritative item, not a read copy.
#[derive(Clone, Copy)]
pub enum Activity {
    Started,
    LegacyStarted,
    Idle,
    Asked,
    Answered,
}

impl Activity {
    pub(super) fn phase(self) -> &'static str {
        match self {
            Self::Started | Self::LegacyStarted => "started",
            Self::Idle => "turn-idle",
            Self::Asked => "asked",
            Self::Answered => "answered",
        }
    }

    pub(super) fn from_args(args: &Value) -> Option<Self> {
        match args["_kuvoLifecycle"].as_str()? {
            "started" if args.get("_kuvoTurnComputer").is_some() => Some(Self::Started),
            "started" => Some(Self::LegacyStarted),
            "turn-idle" if args.get("_kuvoTurnComputer").is_some() => Some(Self::Idle),
            "asked" => Some(Self::Asked),
            "answered" => Some(Self::Answered),
            _ => None, // Older computers' "ended" must not move an item to review.
        }
    }

    fn target(self) -> &'static str {
        match self {
            Self::Asked => "needs-you",
            _ => "in-progress",
        }
    }
}

/// A start's move is kept separately from explicit status choices. The history
/// is the source of the previous status; the small receipt also survives the
/// bounded history dropping that entry.
pub(super) fn remember_start(row: &mut Value, previous: &str, session: &Value, now: i64) {
    row["automaticProgress"] = json!({"from":previous,"to":"in-progress","session":session,"at":now});
}

fn previous_status(item: &Item) -> Option<&'static str> {
    let start = item.saved.get("automaticProgress")?;
    // A rollback might have changed the status without clearing the receipt.
    // A later move must match the last automatic movement we recorded.
    let last = start.get("lastMove").unwrap_or(start);
    if item.events.iter().rev()
        .find(|event| event["kind"] == "moved" && event["from"] != event["to"])
        .is_some_and(|event| {
            event["at"] != last["at"] || event["by"]["session"] != last["session"]
                || event["from"] != last["from"] || event["to"] != last["to"]
        })
    {
        return None;
    }
    let prior = item.events.iter().rev()
        .find(|event| {
            event["kind"] == "moved" && event["at"] == start["at"]
                && event["by"]["session"] == start["session"]
                && event["to"] == "in-progress" && event["from"] == start["from"]
        })
        .map_or(&start["from"], |event| &event["from"]);
    match prior.as_str()? {
        "todo" => Some("todo"),
        "backlog" => Some("backlog"),
        "waiting" => Some("waiting"),
        _ => None,
    }
}

/// Whether a recorded turn is the one `args` speak of: on the same computer, and begun by the same
/// message. A turn right behind another has no idle between them, so only its id tells them apart.
/// One without an id counts as the same.
fn is_turn(recorded: &Value, args: &Value) -> bool {
    recorded["running"] == true && recorded["computer"] == args["_kuvoTurnComputer"]
        && (recorded["turn"].is_null() || args["_kuvoTurn"].is_null() || recorded["turn"] == args["_kuvoTurn"])
}

fn recorded_work(item: &Item, except: Option<&str>) -> bool {
    item.sessions.iter().any(|link| {
        link["session"].as_str() != except && link["activeTurn"]["running"] == true
            && crate::queue::view::on_it(item, link)
    })
}

/// `args`: the lifecycle write's own, naming its computer and turn.
pub(super) fn activity_status<'a>(
    item: &'a Item,
    session: &str,
    activity: Activity,
    args: &Value,
    other_work: bool,
) -> Option<&'a str> {
    if item.removed.is_some() {
        return None;
    }
    let link = item.sessions.iter().find(|link| link["session"] == session)?;
    let on_it = crate::queue::view::on_it(item, link);
    let active = link["activeTurn"]["running"] == true;
    let this_turn = is_turn(&link["activeTurn"], args);
    // A link isn't necessarily work on this item. An idle only clears a turn
    // recorded by this computer, not a later turn on a different computer.
    if !matches!(activity, Activity::Answered | Activity::Idle) && !on_it {
        return None;
    }
    let started = link["firstTurn"] == true || item.events.iter().any(|event| {
        event["kind"] == "started"
            && event["by"]["session"] == session
            && event["at"].as_f64().unwrap_or_default() >= link["since"].as_f64().unwrap_or_default()
    });
    let other_active = other_work || recorded_work(item, Some(session));
    match (activity, item.status.as_str()) {
        (Activity::Started, "todo" | "backlog" | "waiting") if !this_turn => Some("in-progress"),
        (Activity::LegacyStarted, "todo" | "backlog" | "waiting") => Some("in-progress"),
        (Activity::Started, "in-progress") if !this_turn => Some("in-progress"),
        (Activity::Started, "needs-you") if !this_turn && !automatic_asks(item).is_empty() => Some("needs-you"),
        (Activity::LegacyStarted, "in-progress") if !started => Some("in-progress"),
        (Activity::Idle, "in-progress") if this_turn && !other_active => {
            Some(previous_status(item).unwrap_or("in-progress"))
        }
        (Activity::Idle, _) if this_turn => Some(&item.status),
        (Activity::Asked, "in-progress") => Some("needs-you"),
        (Activity::Asked, "todo" | "backlog" | "waiting")
            if previous_status(item) == Some(item.status.as_str()) => Some("needs-you"),
        (Activity::Asked, "needs-you") if !automatic_asks(item).is_empty() && !automatic_asks(item).iter().any(|id| id == session) => Some("needs-you"),
        (Activity::Answered, "needs-you") if automatic_asks(item).iter().any(|id| id == session) =>
            Some(if automatic_asks(item).len() != 1 { "needs-you" }
                else if !active && !other_active { previous_status(item).unwrap_or("in-progress") }
                else { "in-progress" }),
        _ => None,
    }
}

impl Writer {
    /// Do not put an item down while another linked session is live here, even
    /// if that session's start event is still in the line.
    pub(super) fn other_work(&self, item: &Item, except: Option<&str>) -> bool {
        let running = self.engine.running_sessions();
        let peers = self.peers.view();
        item.sessions.iter().any(|link| {
            let Some(id) = link["session"].as_str() else { return false; };
            if Some(id) == except || !crate::queue::view::on_it(item, link) { return false; }
            if running.contains(id) { return true; }
            // A computer before turn-idle may still have started work on a
            // linked item. A known turn record wins over its lagging list.
            if link.get("activeTurn").is_some() { return false; }
            peers.owner_of(kuvo_peers::directory::RecordScope::Session, id, self.peers.now())
                .filter(|owner| !owner.local)
                .and_then(|owner| peers.peer_sessions(&owner.key?))
                .is_some_and(|rows| rows.iter().any(|row| row.id == id
                    && row.facts.at_work.unwrap_or(row.facts.running == Some(true))))
        })
    }
}

pub(super) fn automatic_asks(item: &Item) -> Vec<String> {
    store::array(item.saved.get("needsYouAutomatically"))
        .iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

impl StartLink {
    /// Recover the automatic waiting state after a restart, including an ask
    /// that was answered just before the previous resident stopped.
    pub(crate) async fn waiting_sessions(&self) -> HashSet<String> {
        if self.0.store.wait_ready().await.is_err() { return HashSet::new(); }
        let store = self.0.store.clone();
        blocking(move || {
            Ok(store.items()?.iter()
                .filter(|item| item.removed.is_none() && item.status == "needs-you")
                .flat_map(|item| automatic_asks(item)).collect())
        }).await.unwrap_or_default()
    }

    pub(crate) fn turn_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        store::writes()
    }

    /// On restart, the runtime knows which holders were taken up. A saved
    /// active turn belonging here but not taken up needs its usual idle write.
    /// Also follow queue writes: a member's read copy may arrive after startup.
    /// Do not continually send the same idle while an offline write waits.
    /// True where an agent the last box stopped is still on its way out: look again soon, since
    /// its turn won't go on here and nothing says when it's gone.
    pub(crate) async fn recover_turns(&self, settled: &mut HashSet<(String, String, i64)>) -> bool {
        if self.0.store.wait_ready().await.is_err() { return false; }
        let writer = self.0.clone();
        let computer = writer.here_computer();
        let Ok(candidates) = blocking(move || {
            Ok(writer.store.items()?.iter().filter(|item| item.removed.is_none()).flat_map(|item| {
                let computer = &computer;
                item.sessions.iter()
                    .filter(move |link| link["activeTurn"]["running"] == true
                        && link["activeTurn"]["computer"] == *computer)
                    .filter_map(move |link| Some((item.id.clone(), link["session"].as_str()?.to_owned(),
                        link["activeTurn"]["at"].as_i64()?)))
            }).collect::<HashSet<_>>())
        }).await else { return false; };
        settled.retain(|turn| candidates.contains(turn));
        let live = self.0.engine.running_sessions();
        if candidates.difference(settled).all(|(_, session, _)| live.contains(session)) { return false; }
        let Ok(running) = self.0.engine.recovered_queue_turns().await else { return false; };
        let leaving = candidates.difference(settled)
            .any(|(_, session, _)| running.contains(session) && !live.contains(session));
        let sessions = candidates.difference(settled)
            .filter(|(_, session, _)| !running.contains(session))
            .map(|(_, session, _)| session.clone()).collect::<HashSet<_>>();
        let mut handled = HashSet::new();
        for session in sessions {
            if self.0.turn_from_owner(&session, &self.0.here_computer()) {
                let catalog = self.0.sessions.catalog();
                if self.session_activity(&session, catalog.title(&session).unwrap_or(&session), Activity::Idle).await {
                    handled.insert(session);
                }
            }
        }
        settled.extend(candidates.into_iter().filter(|(_, session, _)| handled.contains(session)));
        leaving
    }

    pub(crate) async fn session_idle(&self, session: &str) {
        let catalog = self.0.sessions.catalog();
        self.session_activity(session, catalog.title(session).unwrap_or(session), Activity::Idle).await;
        if self.0.store.wait_ready().await.is_err() { return; }
        let known = self.1.lock().unwrap_or_else(|error| error.into_inner()).get(session).cloned();
        let Some(known) = known else { return; };
        let store = self.0.store.clone();
        let session_id = session.to_owned();
        let Ok(pending) = blocking(move || {
            Ok(store.items()?.iter()
                .filter(|item| known.contains(&item.id) && !item.sessions.iter().any(|row| row["session"] == session_id))
                .map(|item| item.id.clone()).collect::<HashSet<_>>())
        }).await else { return; };
        let mut links = self.1.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(ids) = links.get_mut(session) {
            ids.retain(|id| pending.contains(id));
            if ids.is_empty() { links.remove(session); }
        }
    }

    /// Use the ordinary queue write path, including forwarding and the offline outbox.
    pub(crate) async fn session_activity(&self, session: &str, title: &str, activity: Activity) -> bool {
        let turn = match activity {
            Activity::Started => self.0.engine.queue_turn(session).await,
            _ => None,
        };
        self.turn_activity(session, title, activity, turn.as_deref()).await
    }

    /// `turn`: the id of the turn that started, where it's known.
    pub(crate) async fn turn_activity(&self, session: &str, title: &str, activity: Activity, turn: Option<&str>) -> bool {
        let writer = &self.0;
        if writer.store.wait_ready().await.is_err() { return false; }
        let home = writer.store.root.parent().and_then(Path::parent).expect("Work Queue under home");
        let known = self.1.lock().unwrap_or_else(|error| error.into_inner()).get(session).cloned().unwrap_or_default();
        // Idle only settles a turn the queue already recorded. Its session
        // may now be deleted (or have stopped using the queue).
        if !kuvo_store::queue_preferences::enabled(home)
            || (!matches!(activity, Activity::Idle) && !writer.engine.queue_session_enabled(session).await)
        {
            return false;
        }
        let mut written = json!({"_kuvoLifecycle":activity.phase(),"_kuvoTurnComputer":writer.here_computer()});
        if let Some(turn) = turn {
            written["_kuvoTurn"] = turn.into();
        }
        let source = written.clone();
        let store = writer.store.clone();
        let session_id = session.to_owned();
        let Ok(items) = blocking(move || {
            Ok(store.items()?.iter().filter_map(|item| {
                let status = activity_status(item, &session_id, activity, &source, false).or_else(|| {
                    // The authority can already have the link or start absent in our copy. (Not a
                    // link our copy shows as off the item: it moves nothing, #5568. A session that
                    // took it up a moment ago, before our copy heard, waits for its next turn.)
                    let linked = item.sessions.iter().any(|row| row["session"] == session_id
                        && (matches!(activity, Activity::Answered | Activity::Idle) || crate::queue::view::on_it(item, row)));
                    (item.on_main && item.removed.is_none() && (known.contains(&item.id) || linked))
                        .then_some(activity.target())
                })?;
                let status = status.to_owned();
                Some((item.id.clone(), status))
            }).collect::<Vec<_>>())
        }).await else { return false; };
        if items.is_empty() { return true; }
        let name = limit(&plain_name(title), 200);
        let name = if name.is_empty() { session } else { &name };
        let mut accepted = true;
        for (id, status) in items {
            let caller = kuvo_engine::ActiveTool {
                root: session.to_owned(),
                session: session.to_owned(),
                name: Some(name.to_owned()),
                seat: false,
                group: None,
                directory: None,
                call: None,
            };
            let mut arguments = written.clone();
            arguments["item"] = id.into();
            arguments["status"] = status.into();
            accepted &= writer.run_tool("queue_update", arguments, caller, None, &writer.engine, true)
                .await.is_ok_and(|answer| answer["isError"] != true);
        }
        writer.copies.confirm().await;
        accepted
    }
}

/// The linked session is on the item itself: it said so, or it was started for it. Only such a
/// link shows the item at work while the session works (#812).
pub(in crate::queue::items) fn mark_on_it(row: &mut Value, session: &str) {
    set_on_it(row, session, true);
}

/// The linked session put the item down (sent it for review, to wait, or on to another), still
/// linked: it no longer shows at work while that session works on something else (#812).
pub(in crate::queue::items) fn put_down(row: &mut Value, session: &str) {
    set_on_it(row, session, false);
}

fn set_on_it(row: &mut Value, session: &str, on: bool) {
    if let Some(link) = row["sessions"].as_array_mut()
        .and_then(|links| links.iter_mut().find(|link| link["session"] == session))
    {
        link["onIt"] = on.into();
    }
}

/// A link's first working turn has been seen, also for older computers which
/// send only starts and do not record the lifetime of each turn.
pub(super) fn mark_first_turn(row: &mut Value, session: &str) {
    if let Some(link) = row["sessions"].as_array_mut()
        .and_then(|links| links.iter_mut().find(|link| link["session"] == session))
    {
        link["firstTurn"] = true.into();
    }
}

/// Record a running turn on the authority, so another session's idle cannot
/// mistake a late session list or read copy for proof that everyone stopped.
/// Taking the item up again in the same turn leaves its record as it is.
pub(super) fn record_turn(row: &mut Value, session: &str, args: &Value, active: bool, now: i64) {
    if let Some(link) = row["sessions"].as_array_mut()
        .and_then(|links| links.iter_mut().find(|link| link["session"] == session))
    {
        if active && is_turn(&link["activeTurn"], args) {
            return;
        }
        link["activeTurn"] = json!({"computer":args["_kuvoTurnComputer"],"running":active,"at":now});
        if active && args["_kuvoTurn"].is_string() {
            link["activeTurn"]["turn"] = args["_kuvoTurn"].clone();
        }
    }
}

/// A new item taken up without a chosen status would otherwise start in Todo.
/// Keep that default in its history, just as for a previously saved Todo.
pub(super) fn record_new_work(row: &mut Value, args: &Value, who: &Value, auto_start: bool, now: i64) {
    if args.get("_kuvoTurnComputer").is_some()
        && let Some(session) = who["session"].as_str()
    {
        record_turn(row, session, args, true, now);
        if auto_start {
            append_event(row, json!({"at":now,"by":who,"kind":"moved","from":"todo","to":"in-progress"}));
            remember_start(row, "todo", &who["session"], now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_chat_assignment_needs_the_saved_task_and_its_owner() {
        let mut row = working_item();
        row["created"] = json!({"at":1,"by":{"user":true}});
        row["assignee"] = json!({"kind":"bot","id":"bot_lead"});
        row["title"] = json!("Check the screenshot");
        let read = |row: &Value| Item::read("ses_lead", row).unwrap();
        let allowed = |row: &Value| assigned(&read(row), "ses_lead", "bot_lead", "Check the screenshot", Some("ses_one"));
        assert!(allowed(&row));
        assert!(!assigned(&read(&row), "ses_lead", "bot_lead", "Deploy", Some("ses_one")));
        assert!(!assigned(&read(&row), "ses_lead", "bot_other", "Check the screenshot", None));
        row["events"] = json!([{"at":2,"kind":"edited","fields":["title"],"by":{"session":"ses_cpu","name":"Manager"}}]);
        assert!(!allowed(&row));
        row["events"] = json!([]);
        row["created"]["by"] = json!({"session":"ses_cpu","name":"Manager"});
        assert!(!allowed(&row));
    }

    #[test]
    fn only_the_person_takes_a_group_chats_task_back() {
        let person = json!({"user":true});
        let agent = json!({"session":"ses_cpu","name":"Manager"});
        let changes = [
            (json!({"status":"canceled"}), json!({"kind":"moved","from":"in-progress","to":"canceled"})),
            (json!({"status":"done"}), json!({"kind":"done"})),
            (json!({"assignee":{"kind":"bot","id":"bot_other"}}), json!({"kind":"edited","fields":["assignee"]})),
            (json!({"title":"Check the logs"}), json!({"kind":"edited","fields":["title"]})),
        ];
        for (change, event) in changes {
            for (who, back) in [(&person, true), (&agent, false)] {
                let mut row = working_item();
                row["assignee"] = json!({"kind":"bot","id":"bot_lead"});
                row["title"] = json!("Check the screenshot");
                let read = |row: &Value| taken_back(&Item::read("ses_lead", row).unwrap(), "ses_lead", "bot_lead", "Check the screenshot");
                assert!(!read(&row));
                for (field, value) in change.as_object().unwrap() {
                    row[field] = value.clone();
                }
                let mut event = event.clone();
                event["at"] = json!(3);
                event["by"] = who.clone();
                append_event(&mut row, event);
                assert_eq!(read(&row), back, "{change} by {who}");
            }
        }
    }

    fn working_item() -> Value {
        let mut row = json!({
            "id": format!("wqi_{}", "u".repeat(20)),
            "title": "Shared work", "status": "in-progress", "order": 5,
            "sessions": [{"session":"ses_one","since":1,"onIt":true,"activeTurn":{"running":true}}],
            "events": [{"at":1,"by":{"session":"ses_one","name":"One"},"kind":"moved",
                "from":"waiting","to":"in-progress"}]
        });
        remember_start(&mut row, "waiting", &json!("ses_one"), 1);
        row
    }

    fn update(row: &mut Value, args: Value) -> Item {
        let who = json!({"session":"ses_one","name":"One"});
        unlink_sessions("usr_you", row, &args, &who, 3, &[], |_| false);
        Item::read("usr_you", row).unwrap()
    }

    #[test]
    fn unlinking_the_last_worker_restores_waiting() {
        let item = update(&mut working_item(), json!({"unlink":["ses_one"]}));
        assert!(item.sessions.is_empty());
        assert_eq!(item.status, "waiting");
        assert_eq!(item.order, 0.0);
        let moved = item.events.last().unwrap();
        assert_eq!(moved["from"], "in-progress");
        assert_eq!(moved["to"], "waiting");
    }

    #[test]
    fn unlinking_leaves_another_turn_in_progress_until_it_too_is_unlinked() {
        let mut row = working_item();
        row["sessions"].as_array_mut().unwrap().push(json!({"session":"ses_two","onIt":true,"activeTurn":{"running":true}}));
        let item = update(&mut row, json!({"unlink":["ses_one"]}));
        assert_eq!(item.status, "in-progress");
        assert_eq!(item.sessions[0]["session"], "ses_two");
        assert_eq!(update(&mut row, json!({"unlink":["ses_two"]})).status, "waiting");
    }

    #[test]
    fn unlinking_leaves_needs_you_until_the_last_question_is_unlinked() {
        let mut row = working_item();
        row["sessions"].as_array_mut().unwrap().push(json!({"session":"ses_two","onIt":true,"activeTurn":{"running":false}}));
        row["status"] = "needs-you".into();
        row["needsYouAutomatically"] = json!(["ses_one","ses_two"]);
        row["automaticProgress"]["lastMove"] =
            json!({"at":2,"session":"ses_two","from":"in-progress","to":"needs-you"});
        append_event(&mut row, json!({"kind":"moved","at":2,"by":{"session":"ses_two","name":"Two"},
            "from":"in-progress","to":"needs-you"}));
        assert_eq!(update(&mut row, json!({"unlink":["ses_one"]})).status, "needs-you");
        let item = update(&mut row, json!({"unlink":["ses_two"]}));
        assert_eq!(item.status, "waiting");
        assert_eq!(item.events.last().unwrap()["from"], "needs-you");
    }

    #[test]
    fn unlinking_respects_a_later_manual_move_even_with_an_old_receipt() {
        let mut row = working_item();
        append_event(&mut row, json!({"kind":"moved","at":2,"by":{"user":true},
            "from":"in-progress","to":"in-review"}));
        append_event(&mut row, json!({"kind":"moved","at":3,"by":{"user":true},
            "from":"in-review","to":"in-progress"}));
        assert_eq!(update(&mut row, json!({"unlink":["ses_one"]})).status, "in-progress");
    }

    #[test]
    fn working_false_keeps_the_status_when_the_last_worker_stops() {
        let item = update(&mut working_item(), json!({"working":false}));
        assert!(item.sessions.is_empty());
        assert_eq!(item.status, "in-progress");
    }

    /// A question posted durably can outlive its turn (the turn's Idle moves the item back to
    /// Todo first); when the question's Asked arrives, the linked item still moves to Needs you.
    #[test]
    fn an_open_question_moves_a_linked_item_from_todo_to_needs_you() {
        let item = Item::read(
            "usr_you",
            &json!({
                "id": format!("wqi_{}", "q".repeat(20)),
                "title": "Decision",
                "status": "todo",
                "order": 1,
                "sessions": [{"session": "ses_q", "since": 1, "onIt": true}],
                "events": [
                    {"at": 1, "by": {"session": "ses_q", "name": "Decision"}, "kind": "moved", "from": "todo", "to": "in-progress"},
                    {"at": 2, "by": {"session": "ses_q", "name": "Decision"}, "kind": "moved", "from": "in-progress", "to": "todo"},
                ],
                "automaticProgress": {
                    "from": "todo", "to": "in-progress", "session": "ses_q", "at": 1,
                    "lastMove": {"at": 2, "session": "ses_q", "from": "in-progress", "to": "todo"},
                },
            }),
        )
        .unwrap();
        let args = json!({"_kuvoLifecycle": "asked", "_kuvoTurnComputer": "lab"});
        assert_eq!(
            activity_status(&item, "ses_q", Activity::Asked, &args, false),
            Some("needs-you")
        );
    }

    /// A person moving a linked item to Todo, Backlog or Waiting by hand clears its automatic
    /// receipt: an open question must not override their choice, nor move it again when answered.
    #[test]
    fn a_hand_moved_item_is_not_overridden_by_a_question_or_its_answer() {
        for status in ["todo", "backlog", "waiting"] {
            let item = Item::read(
                "usr_you",
                &json!({
                    "id": format!("wqi_{}", "q".repeat(20)),
                    "title": "Decision",
                    "status": status,
                    "order": 1,
                    "sessions": [{"session": "ses_q", "since": 1, "onIt": true}],
                    "events": [
                        {"at": 1, "by": {"session": "ses_q", "name": "Decision"}, "kind": "moved", "from": "todo", "to": "in-progress"},
                        {"at": 2, "by": {"user": true}, "kind": "moved", "from": "in-progress", "to": status},
                    ],
                }),
            )
            .unwrap();
            let args = json!({"_kuvoLifecycle": "asked", "_kuvoTurnComputer": "lab"});
            assert_eq!(activity_status(&item, "ses_q", Activity::Asked, &args, false), None, "{status}");
            let answered = json!({"_kuvoLifecycle": "answered", "_kuvoTurnComputer": "lab"});
            assert_eq!(activity_status(&item, "ses_q", Activity::Answered, &answered, false), None, "{status}");
        }
    }
}
