//! Link work without keeping a conversation attached to more than three items.
use super::*;
use std::collections::BTreeMap;

const MAX_LINKS: usize = 3;

impl Writer {
    pub(in crate::queue::items) fn link_session(
        &self,
        all: &[Item],
        docs: &mut BTreeMap<String, Document>,
        row: &mut Value,
        session: &str,
        who: &Value,
        now: i64,
    ) -> Result<bool, Refusal> {
        let mut sessions = store::array(row.get("sessions")).to_vec();
        if sessions.iter().any(|entry| entry["session"] == session) {
            return Ok(false);
        }
        let others = all
            .iter()
            .filter(|item| row["id"] != item.id)
            .filter_map(|item| {
                let link = item
                    .sessions
                    .iter()
                    .find(|link| link["session"] == session)?;
                Some((item, link["since"].as_f64().unwrap_or(0.0)))
            });
        if others.clone().count() >= MAX_LINKS
            && let Some((oldest, _)) = others.min_by(|(_, left), (_, right)| left.total_cmp(right))
        {
            let document = self.document(docs, &oldest.owner, now)?;
            let saved = document
                .items
                .find_mut(|entry| entry["id"] == oldest.id)
                .ok_or_else(|| bad("The earlier Work Queue link could not be found."))?;
            if !unlink_session(saved, session, who, now, all) {
                append_event(
                    saved,
                    json!({"at":now,"by":who,"kind":"edited","fields":["sessions"]}),
                );
            }
            saved["updated"] = json!({"at":now,"by":who});
            self.observe_known(saved, &oldest.id);
        }
        // (Not on it until it says so or was started for it, whatever its history says, #812.)
        let mut link = json!({"session":session,"since":now,"onIt":false});
        if let Some(computer) = self.session_computer(session) {
            link["computer"] = computer.into();
        }
        sessions.push(link);
        row["sessions"] = sessions.into();
        Ok(true)
    }
}

impl Writer {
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

// True when a prior start requires a stop event. A simple link can be removed quietly.
pub(in crate::queue::items) fn unlink_session(
    row: &mut Value,
    session: &str,
    who: &Value,
    now: i64,
    all: &[Item],
) -> bool {
    let mut links = store::array(row.get("sessions")).to_vec();
    let before = links.len();
    links.retain(|entry| entry["session"] != session);
    if links.len() == before {
        return false;
    }
    row["sessions"] = links.into();
    let mut asking = store::array(row.get("needsYouAutomatically")).to_vec();
    let before = asking.len();
    asking.retain(|id| id != session);
    if asking.len() != before {
        if asking.is_empty() {
            row.as_object_mut().expect("queue item").remove("needsYouAutomatically");
            if row["status"] == "needs-you" {
                row["status"] = "in-progress".into();
                row["order"] = json!(place(all, row["id"].as_str(), "in-progress", false));
                append_event(row, json!({"at":now,"by":who,"kind":"moved","from":"needs-you","to":"in-progress"}));
            }
        } else {
            row["needsYouAutomatically"] = asking.into();
        }
    }
    if last_word(row, session) != Some("started") {
        return false;
    }
    let mut stop = json!({"at":now,"by":who,"kind":"stopped"});
    if who["session"] != session {
        stop["session"] = session.into();
    }
    append_event(row, stop);
    true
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

impl StartLink {
    pub(super) fn new(writer: Writer) -> Self {
        Self(writer, Default::default())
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
                && !item
                    .sessions
                    .iter()
                    .any(|link| link["session"] == session.as_str())
            {
                let mut docs = BTreeMap::new();
                let mut row = Value::Object((*item.saved).clone());
                writer.link_session(&all, &mut docs, &mut row, &session, &starter, now)?;
                mark_on_it(&mut row, &session);
                append_event(
                    &mut row,
                    json!({"at":now,"by":starter,"kind":"linked","to":session}),
                );
                row["updated"] = json!({"at":now,"by":starter});
                let document = writer.document(&mut docs, &item.owner, now)?;
                document.items.retain(|each| each["id"] != item.id);
                document.items.push(row);
                for document in docs.into_values() {
                    document.save(&writer.store).map_err(storage_refusal)?;
                }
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
    Asked,
    Answered,
}

impl Activity {
    pub(super) fn phase(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Asked => "asked",
            Self::Answered => "answered",
        }
    }

    pub(super) fn from_phase(phase: &str) -> Option<Self> {
        match phase {
            "started" => Some(Self::Started),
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

pub(super) fn activity_status(item: &Item, session: &str, activity: Activity) -> Option<&'static str> {
    if item.removed.is_some() {
        return None;
    }
    let link = item.sessions.iter().find(|link| link["session"] == session)?;
    // (Only a session on the item moves it, as only it shows the item at work (#812): a handed or
    // linked item stays put while its session works on something else (#5568). Answering gives
    // back a Needs you its own question made, whatever it's on now.)
    if !matches!(activity, Activity::Answered) && !crate::queue::view::on_it(item, link) {
        return None;
    }
    let started = link["firstTurn"] == true || item.events.iter().any(|event| {
        event["kind"] == "started"
            && event["by"]["session"] == session
            && event["at"].as_f64().unwrap_or_default() >= link["since"].as_f64().unwrap_or_default()
    });
    match (activity, item.status.as_str()) {
        (Activity::Started, "todo" | "backlog" | "waiting") => Some("in-progress"),
        (Activity::Started, "in-progress") if !started => Some("in-progress"),
        (Activity::Asked, "in-progress") => Some("needs-you"),
        (Activity::Asked, "needs-you") if !automatic_asks(item).is_empty() && !automatic_asks(item).iter().any(|id| id == session) => Some("needs-you"),
        (Activity::Answered, "needs-you") if automatic_asks(item).iter().any(|id| id == session) =>
            Some(if automatic_asks(item).len() == 1 { "in-progress" } else { "needs-you" }),
        _ => None,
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
                .flat_map(automatic_asks).collect())
        }).await.unwrap_or_default()
    }

    pub(crate) async fn session_idle(&self, session: &str) {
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
    pub(crate) async fn session_activity(&self, session: &str, title: &str, activity: Activity) {
        let writer = &self.0;
        if writer.store.wait_ready().await.is_err() { return; }
        let home = writer.store.root.parent().and_then(Path::parent).expect("Work Queue under home");
        let known = self.1.lock().unwrap_or_else(|error| error.into_inner()).get(session).cloned().unwrap_or_default();
        if !kuvo_store::queue_preferences::enabled(home)
            || !writer.engine.queue_session_enabled(session).await
        {
            return;
        }
        let store = writer.store.clone();
        let session_id = session.to_owned();
        let Ok(items) = blocking(move || {
            Ok(store.items()?.into_iter().filter_map(|item| {
                let status = activity_status(&item, &session_id, activity).or_else(|| {
                    // The authority can already have the link or start absent in our copy. (Not a
                    // link our copy shows as off the item: it moves nothing, #5568. A session that
                    // took it up a moment ago, before our copy heard, waits for its next turn.)
                    let linked = item.sessions.iter().any(|row| row["session"] == session_id
                        && (matches!(activity, Activity::Answered) || crate::queue::view::on_it(&item, row)));
                    (item.on_main && item.removed.is_none() && (known.contains(&item.id) || linked))
                        .then_some(activity.target())
                })?;
                Some((item.id, status))
            }).collect::<Vec<_>>())
        }).await else { return; };
        if items.is_empty() { return; }
        let name = limit(&plain_name(title), 200);
        let name = if name.is_empty() { session } else { &name };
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
            let arguments = json!({"item":id,"status":status,"_kuvoLifecycle":activity.phase()});
            let _ = writer.run_tool("queue_update", arguments, caller, None, &writer.engine, true).await;
        }
        writer.copies.confirm().await;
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

/// A link's first working turn has been seen. Avoid rewriting an already
/// In progress item on subsequent starts.
pub(super) fn mark_first_turn(row: &mut Value, session: &str) {
    if let Some(link) = row["sessions"].as_array_mut()
        .and_then(|links| links.iter_mut().find(|link| link["session"] == session))
    {
        link["firstTurn"] = true.into();
    }
}
