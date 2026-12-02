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
                .iter_mut()
                .find(|entry| entry["id"] == oldest.id)
                .ok_or_else(|| bad("The earlier Work Queue link could not be found."))?;
            if !unlink_session(saved, session, who, now) {
                append_event(
                    saved,
                    json!({"at":now,"by":who,"kind":"edited","fields":["sessions"]}),
                );
            }
            saved["updated"] = json!({"at":now,"by":who});
            self.observe_known(saved, &oldest.id);
        }
        let mut link = json!({"session":session,"since":now});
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
) -> bool {
    let mut links = store::array(row.get("sessions")).to_vec();
    let before = links.len();
    links.retain(|entry| entry["session"] != session);
    if links.len() == before {
        return false;
    }
    row["sessions"] = links.into();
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
            let now = Timestamp::now().as_millisecond();
            let (all, compaction) = writer.changes(now)?;
            let found = writer.refs.parse(&reference).and_then(|parsed| {
                let open = |item: &&Item| item.removed.is_none() && !status::closed(&item.status);
                writer.refs.named(&all, &parsed).find(open).cloned()
            });
            if let Some(item) = found
                && writer.admit(&item.owner).is_ok()
                && edit::refuse_handing(&item).is_ok()
                && !item
                    .sessions
                    .iter()
                    .any(|link| link["session"] == session.as_str())
            {
                let mut docs = BTreeMap::new();
                let mut row = Value::Object(item.saved.clone());
                writer.link_session(&all, &mut docs, &mut row, &session, &starter, now)?;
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
            self.session_activity(session, catalog.title(session).unwrap_or(session), true).await;
        }
    }
}

/// Conditional changes are checked again under the queue writer's lock on the
/// computer keeping the item, not just against the caller's read copy.
pub(super) fn activity_status(item: &Item, session: &str, working: bool) -> Option<&'static str> {
    if item.removed.is_some() {
        return None;
    }
    let link = item.sessions.iter().find(|link| link["session"] == session)?;
    // Explicit working:true already records a start for this link.
    let started = link["firstTurn"] == true || item.events.iter().any(|event| {
        event["kind"] == "started"
            && event["by"]["session"] == session
            && event["at"].as_f64().unwrap_or_default() >= link["since"].as_f64().unwrap_or_default()
    });
    match (working, item.status.as_str()) {
        (true, "todo" | "backlog" | "waiting") => Some("in-progress"),
        (true, "in-progress") if !started => Some("in-progress"),
        (true, "in-review") if automatic_review(item) => Some("in-progress"),
        (false, "in-progress") => Some("in-review"),
        _ => None,
    }
}

// Older boxes wrote the end note and the status event together, without marking
// the event. Recognize those writes too, even if the conversation was renamed.
fn end_note(note: &Value, session: &str) -> bool {
    note["by"]["session"] == session
        && note["text"].as_str().is_some_and(|text| {
            text.starts_with("Session \"") && text.ends_with("\" ended its turn.")
        })
}

fn automatic_review(item: &Item) -> bool {
    // The newest real status move, not a reorder, decides. The durable flag
    // remains after the bounded history has dropped that move.
    let automatic = item.saved.get("reviewedAutomatically").unwrap_or(&Value::Null);
    let Some(event) = item.events.iter().rev().find(|event| {
        event["kind"] == "moved" && event["to"] == "in-review" && event["from"] != event["to"]
    }) else {
        return automatic["at"].is_number() && automatic["session"].is_string();
    };
    (automatic["at"] == event["at"] && automatic["session"] == event["by"]["session"])
        || event["by"]["session"].as_str().is_some_and(|session| {
        item.notes.iter().any(|note| {
            note["at"] == event["at"] && end_note(note, session)
        })
    })
}

/// The main checks this against its own row, not a potentially older read copy.
pub(super) fn has_end_note(item: &Item, session: &str) -> bool {
    item.sessions.iter().find(|link| link["session"] == session).is_some_and(|link| {
        link["endNoted"] == true || item.notes.iter().any(|note| {
            note["at"].as_f64().unwrap_or_default() >= link["since"].as_f64().unwrap_or_default()
                && end_note(note, session)
        })
    })
}

pub(super) fn mark_end_noted(row: &mut Value, session: &str) {
    if let Some(link) = row["sessions"].as_array_mut()
        .and_then(|links| links.iter_mut().find(|link| link["session"] == session))
    {
        link["endNoted"] = true.into();
    }
}

impl StartLink {
    /// A real turn has started or become idle. Use the ordinary queue tool
    /// write path, including main-computer forwarding and its offline outbox.
    pub async fn session_activity(&self, session: &str, title: &str, working: bool) {
        let writer = &self.0;
        let home = writer.store.root.parent().and_then(Path::parent).expect("Work Queue under home");
        let known = {
            let mut links = self.1.lock().unwrap_or_else(|error| error.into_inner());
            if working { links.get(session).cloned() } else { links.remove(session) }
        }.unwrap_or_default();
        if !kuvo_store::queue_preferences::enabled(home)
            || !writer.engine.queue_session_enabled(session).await
        {
            return;
        }
        let store = writer.store.clone();
        let session_id = session.to_owned();
        let Ok(items) = blocking(move || {
            Ok(store.seen_items()?.into_iter().filter_map(|item| {
                let status = activity_status(&item, &session_id, working).or_else(|| {
                    // The main may already have the link or the start that our
                    // read copy hasn't received yet. It checks both in its lock.
                    let linked = item.sessions.iter().any(|row| row["session"] == session_id);
                    let pending_link = known.contains(&item.id) && !linked;
                    (item.on_main && item.removed.is_none() && (pending_link || linked))
                        .then_some(if working { "in-progress" } else { "in-review" })
                })?;
                Some((item.id, status))
            }).collect::<Vec<_>>())
        }).await else { return; };
        let name = limit(&plain_name(title), 200);
        let name = if name.is_empty() { session } else { &name };
        if items.is_empty() {
            return;
        }
        for (id, status) in items {
            let caller = kuvo_engine::ActiveTool {
                root: session.to_owned(),
                name: Some(name.to_owned()),
                seat: false,
                group: None,
                directory: None,
                call: None,
            };
            let mut arguments = json!({"item":id,"status":status,"_kuvoLifecycle":if working {"started"} else {"ended"}});
            if !working {
                arguments["note"] = format!("Session \"{name}\" ended its turn.").into();
            }
            // A refusal (e.g. GitHub closed this item) is not a turn failure.
            let _ = writer.run_tool("queue_update", arguments, caller, None, &writer.engine, true).await;
        }
        writer.copies.confirm().await;
    }
}

impl Writer {
    /// Don't present a shared item for review while another linked turn runs.
    /// The authority knows its local turns directly and the other computers'
    /// current activity through the same session lists the app reads.
    pub(super) fn another_session_running(&self, item: &Item, ended: &str) -> bool {
        let view = self.peers.view();
        item.sessions.iter().filter_map(|link| link["session"].as_str())
            .filter(|session| *session != ended)
            .any(|session| {
                if self.engine.session_running(session) {
                    return true;
                }
                view.owner_of(RecordScope::Session, session, self.peers.now())
                    .filter(|owner| !owner.local)
                    .and_then(|owner| owner.key)
                    .and_then(|key| view.peer_sessions(&key))
                    .is_some_and(|rows| rows.iter().any(|row| row.id == session && row.facts.running == Some(true)))
            })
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
