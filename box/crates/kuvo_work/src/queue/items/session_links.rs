//! Session links and participation in Work Queue items.
use super::*;
use super::tools::said;
use crate::queue::turns::HELD;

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

/// Takes off the links an agent asked for: its own with working: false, others by name.
pub(super) fn unlink_sessions(row: &mut Value, args: &Value, who: &Value, now: i64) {
    let mut remove = |session: &str| {
        let Some(links) = row.get_mut("sessions").and_then(Value::as_array_mut) else { return };
        let count = links.len();
        links.retain(|link| link["session"] != session);
        if links.len() != count && last_word(row, session) == Some("started") {
            let mut stop = json!({"at":now,"by":who,"kind":"stopped"});
            if who["session"] != session {
                stop["session"] = session.into();
            }
            append_event(row, stop);
        }
    };
    if args["working"] == false && let Some(session) = who["session"].as_str() {
        remove(session);
    }
    for session in named_sessions(&args["unlink"]) {
        remove(session);
    }
}

/// The item a session started with a tool is for, linked before the session sees its task: the one
/// the call names (`item`), else the first its task mentions. Nothing where it's closed, gone, or
/// can't be changed here.
#[derive(Clone)]
pub struct StartLink(pub(super) Writer);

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
        && {
            let events = item.events();
            events.len() < 50
                && !events.iter().any(|event| event["kind"] == "edited" && event["by"]["user"] != true
                    && event["fields"].as_array().is_none_or(|fields| fields.iter()
                        .any(|field| matches!(field.as_str(), Some("title" | "body" | "assignee")))))
        }
}

/// Whether the person took this task back from who it was assigned to: closed, deleted, given to
/// someone else or worded anew by them. An agent's own change to it says nothing of the person.
fn taken_back(item: &Item, session: &str, bot: &str, words: &str) -> bool {
    let elsewhere = match item.saved.get("assignee") {
        Some(who) if !who.is_null() => who["kind"] != "bot" || who["id"] != bot,
        _ => item.owner != session,
    };
    closed_by_person(item, words)
        || elsewhere && persons_last(item, ASSIGNEE)
}

const WORDS: &str = "wordsByUser";
const ASSIGNEE: &str = "assigneeByUser";
const STATUS: &str = "statusByUser";
const DELETED: &str = "deletedByUser";

fn affects(event: &Value, field: &str) -> bool {
    match field {
        DELETED => event["kind"] == "deleted",
        STATUS => event["kind"] == "done" || event["kind"] == "moved" && event["from"] != event["to"],
        ASSIGNEE => event["kind"] == "handed" || edits(event, &["assignee"]),
        WORDS => edits(event, &["title", "body"]),
        _ => false,
    }
}

/// Time of the edit, positive for the person and negative for an agent.
/// The sign breaks ties in favour of the person. The time of retirement can
/// be much later and in the opposite order on two computers.
fn decision(event: &Value, revisions: Option<&Value>) -> i64 {
    let at = crate::queue::copies::reconcile::event_time(revisions, event).max(1);
    if event["by"]["user"] == true { at } else { -at }
}

fn rank(value: i64) -> (u64, bool) {
    (value.unsigned_abs(), value > 0)
}

pub(in crate::queue) fn later_author(field: &str, a: &Value, b: &Value) -> Option<bool> {
    if !matches!(field, WORDS | ASSIGNEE | STATUS | DELETED) || a == b {
        return None;
    }
    Some(rank(b.as_i64().unwrap_or_default()) > rank(a.as_i64().unwrap_or_default()))
}

fn visible_decision(events: &[Value], field: &str, revisions: Option<&Value>) -> i64 {
    events.iter().rfind(|event| affects(event, field)).map_or(0, |event| decision(event, revisions))
}

/// A later decision still in the history already tells us who made it.
/// Save it only when it too leaves, comparing each field of a combined edit separately.
pub(in crate::queue) fn retire(item: &mut Value, event: &Value, kept: &[Value]) {
    for field in [WORDS, ASSIGNEE, STATUS, DELETED] {
        if affects(event, field) {
            let revisions = item.get("revisions");
            let edit = decision(event, revisions);
            if rank(edit) > rank(item[field].as_i64().unwrap_or_default())
                && rank(edit) > rank(visible_decision(kept, field, revisions))
            {
                item[field] = edit.into();
            }
        }
    }
}

fn persons_last(item: &Item, field: &str) -> bool {
    let saved = item.saved.get(field).and_then(Value::as_i64).unwrap_or_default();
    let visible = visible_decision(&item.events(), field, item.saved.get("revisions"));
    if rank(visible) > rank(saved) { visible > 0 } else { saved > 0 }
}

fn edits(event: &Value, names: &[&str]) -> bool {
    event["kind"] == "edited"
        && event["fields"].as_array().into_iter().flatten().any(|f| f.as_str().is_some_and(|f| names.contains(&f)))
}

/// Whether the person closed or deleted it, or worded it anew.
fn closed_by_person(item: &Item, words: &str) -> bool {
    item.removed.is_some() && persons_last(item, DELETED)
        || status::closed(&item.status)
            && persons_last(item, STATUS)
        || !item.title.contains(words) && !item.body.contains(words) && persons_last(item, WORDS)
}

/// An item's title, an empty line and its text.
fn words_of(item: &Item) -> String {
    format!("{}\n\n{}", item.title.trim(), item.body.trim()).trim().to_owned()
}

impl StartLink {
    pub(super) fn new(writer: Writer) -> Self {
        Self(writer)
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

    /// The ID and the words of a task the person gave this bot.
    pub(crate) async fn given_words(&self, session: &str, bot: &str, number: u64) -> Option<(String, String)> {
        let writer = self.0.clone();
        writer.store.opened().await.ok()?;
        let (session, bot) = (session.to_owned(), bot.to_owned());
        tokio::task::spawn_blocking(move || {
            let all = writer.store.items().ok()?;
            let item = writer.refs.find(&all, &writer.refs.parse(&number.to_string())?)?;
            (given(item, &session, &bot) && writer.admit(&session).is_ok())
                .then(|| (item.id.clone(), words_of(item)))
        })
        .await
        .ok()?
    }

    /// The ID and the words of the open item with that number, whoever wrote it and whoever it's
    /// for. None: there's none, or it's closed.
    pub(crate) async fn open_words(&self, number: u64) -> crate::group_chats::Reply<Option<(String, String)>> {
        let writer = self.0.clone();
        let pending = || crate::group_chats::GroupChatError::Unavailable("The Work Queue isn’t ready yet.".into());
        writer.store.opened().await.map_err(|_| pending())?;
        tokio::task::spawn_blocking(move || {
            let all = writer.store.items().ok()?;
            let item = writer.refs.parse(&number.to_string()).and_then(|key| writer.refs.find(&all, &key))
                .filter(|item| item.removed.is_none() && !status::closed(&item.status));
            Some(item.map(|item| (item.id.clone(), words_of(item))))
        })
        .await
        .ok()
        .flatten()
        .ok_or_else(pending)
    }

    /// See `closed_by_person`. An item that isn't known here says nothing.
    pub(crate) async fn closed_by_person(&self, id: &str, words: &str) -> bool {
        let (title, body) = words.split_once("\n\n").unwrap_or((words, ""));
        let (title, body) = (title.trim().to_owned(), body.trim().to_owned());
        self.says(id, move |item| closed_by_person(item, &title) || closed_by_person(item, &body)).await
    }

    async fn says(&self, id: &str, what: impl Fn(&Item) -> bool + Send + 'static) -> bool {
        let writer = self.0.clone();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            writer.store.check_ready().is_ok()
                && writer.store.items().is_ok_and(|all| all.iter().find(|item| item.id == id).is_some_and(|item| what(item)))
        })
        .await
        .unwrap_or(false)
    }

    /// See `taken_back`. An item that isn't known here says nothing.
    pub(crate) async fn taken_back(&self, id: &str, session: &str, bot: &str, words: &str) -> bool {
        let (session, bot, words) = (session.to_owned(), bot.to_owned(), words.trim().to_owned());
        self.says(id, move |item| taken_back(item, &session, &bot, &words)).await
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
        if writer.link_on_main(item, task, &starter, session).await { return; }
        let session_id = session.to_owned();
        let _ = writer.in_turn(move |writer| {
            let session = session_id;
            let now = kuvo_store::now_ms();
            let (all, compaction) = writer.changes()?;
            let found = writer.refs.parse(&reference).and_then(|parsed| {
                let open = |item: &&Item| item.removed.is_none() && !status::closed(&item.status);
                writer.refs.named(&all, &parsed).find(open).cloned()
            });
            if let Some(item) = found
                && writer.admit(&item.owner).is_ok()
            {
                let mut row = item.row();
                if !writer.link_session(&mut row, &session, now) {
                    return compaction.finish(&writer);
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
            compaction.finish(&writer)
        })
        .await;
    }

    pub(crate) fn queue_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        store::writes()
    }

    /// A turn of a session here began, at `began`: the statuses chosen before it, as far as this
    /// computer knows of them, show no longer in place of its turns (`turns`). They're added to `over`,
    /// for `end_held`. (One that's chosen during it, or is only heard of then, shows until the next:
    /// the turn can have done that already by the time its start is looked at here.)
    pub(crate) async fn turn_began(&self, session: &str, began: i64, over: &mut HashSet<Held>) {
        let held = self.held().await;
        over.extend(held.into_iter().flatten().filter(|mark| mark.is_over(session, began)));
    }

    /// Every status that shows in place of a session's turns.
    async fn held(&self) -> Option<HashSet<Held>> {
        let writer = &self.0;
        if writer.store.wait_ready().await.is_err() || !writer.store.follows_turns() { return None; }
        let store = writer.store.clone();
        blocking(move || {
            Ok(store.items()?.iter().flat_map(|item| {
                item.sessions.iter().filter_map(move |link| {
                    let session = link["session"].as_str()?.to_owned();
                    let at = held(item, link)?;
                    let seen = item.hold_seen(&session);
                    Some(Held { item: item.id.clone(), session, at, seen })
                })
            }).collect())
        }).await.ok()
    }

    /// The main takes these marks away, each asked for once, now or as soon as it's there.
    pub(crate) async fn end_held(&self, over: &mut HashSet<Held>) {
        if over.is_empty() { return; }
        let Some(held) = self.held().await else { return };
        let writer = &self.0;
        for mark in std::mem::take(over).into_iter().filter(|mark| held.contains(mark)) {
            let caller = kuvo_engine::ActiveTool {
                root: mark.session.clone(), session: mark.session.clone(),
                name: None, seat: false, group: None, directory: None, call: None,
            };
            let args = json!({"item":mark.item,"_kuvoLifecycle":"started","held":mark.at});
            if let Err(error) = writer.run_tool("queue_update", args, caller, None, &writer.engine, true).await {
                eprintln!("Work Queue: a turn's start wasn't told ({}). It's tried again with the queue's next change.", error.status());
                over.insert(mark);
            }
        }
    }
}

/// A status that was chosen while this session was at the item.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Held {
    item: String,
    session: String,
    at: i64,
    seen: i64,
}

impl Held {
    /// Whether the turn of `session` that began at `began` shows from now on.
    fn is_over(&self, session: &str, began: i64) -> bool {
        self.session == session && self.seen < began
    }
}

/// When the status shown in place of this session's turn was chosen.
fn held(item: &Item, link: &Value) -> Option<i64> {
    let open = matches!(item.status.as_str(), "todo" | "backlog" | "waiting") && item.removed.is_none();
    link[HELD].as_i64().filter(|_| open)
}

impl Writer {
    /// On the main: the session's next turn began (`StartLink::turn_began`), unless the status was
    /// chosen anew since. Nobody changed the item, so it says nothing of it.
    pub(in crate::queue::items) async fn turn_began(&self, args: Value, caller: kuvo_engine::ActiveTool) -> Result<Value, Refusal> {
        self.in_turn(move |writer| {
            let (all, compaction) = writer.changes()?;
            let found = all.iter().find(|item| args["item"] == *item.id).and_then(|item| {
                let link = item.sessions.iter().position(|link| link["session"] == *caller.root)?;
                (held(item, &item.sessions[link])? == args["held"].as_i64()?).then_some((item, link))
            });
            if let Some((item, link)) = found {
                let mut row = item.row();
                row["sessions"][link].as_object_mut().expect("queue link").remove(HELD);
                let updated = Item::read(&item.owner, &row).expect("linked queue item");
                writer.replace_item(item, updated)?;
            }
            compaction.finish(writer)?;
            Ok(said(""))
        }).await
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
        if on {
            // (Whatever was chosen before, it's at it now.)
            link.as_object_mut().expect("queue link").remove(HELD);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_decision_leaving_history_needs_a_marker() {
        let mut row = working_item();
        for at in 2..=51 {
            append_event(&mut row, json!({"at":at,"by":{"session":"ses_one"},"kind":"handed"}));
        }
        append_event(&mut row, json!({"at":52,"by":{"user":true},"kind":"handed"}));
        for at in 53..=102 {
            assert!(row.get(ASSIGNEE).is_none(), "unneeded marker at {at}");
            append_event(&mut row, json!({"at":at,"by":{"session":"ses_one"},"kind":"edited","fields":["priority"]}));
        }
        assert_eq!(row[ASSIGNEE], 52);
    }

    #[test]
    fn a_visible_handoff_must_outrank_the_one_leaving_history() {
        let mut row = working_item();
        let person = json!({"at":10,"by":{"user":true},"kind":"handed"});
        let agent = json!({"at":10,"by":{"session":"ses_one"},"kind":"handed"});
        retire(&mut row, &person, &[agent]);
        assert_eq!(row[ASSIGNEE], 10, "the person's decision wins a tie");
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
                append_event(&mut row, event.clone());
                assert_eq!(read(&row), back, "{change} by {who}");
                for at in 4..=103 {
                    append_event(&mut row, json!({"kind":"edited","fields":["priority"],"by":agent,"at":at}));
                }
                assert_eq!(row["events"].as_array().unwrap().len(), 50);
                assert_eq!(read(&row), back, "after the chat was paused, {change} by {who}");
                let mut changed_again = event.clone();
                changed_again["at"] = json!(104);
                changed_again["by"] = agent.clone();
                append_event(&mut row, changed_again);
                assert!(!read(&row), "a later edit by the agent supersedes the older one");
            }
        }
    }

    fn working_item() -> Value {
        json!({
            "id": format!("wqi_{}", "u".repeat(20)),
            "title": "Shared work", "status": "in-progress", "order": 5,
            "sessions": [{"session":"ses_one","since":1,"onIt":true}],
            "events": [{"at":1,"by":{"session":"ses_one","name":"One"},"kind":"started"}]
        })
    }

    /// The start of a turn is looked at after it, so a status the turn chose already is there by then.
    #[test]
    fn a_turns_start_ends_only_what_was_chosen_before_it() {
        let chosen = |at| Held { item: "wqi_one".into(), session: "ses_one".into(), at, seen: at };
        assert!(chosen(9).is_over("ses_one", 10));
        assert!(!chosen(10).is_over("ses_one", 10));
        assert!(!chosen(11).is_over("ses_one", 10));
        assert!(!chosen(9).is_over("ses_two", 10));
    }

    #[test]
    fn unlinking_takes_off_the_link_and_leaves_the_status() {
        for args in [json!({"working":false}), json!({"unlink":["ses_one"]})] {
            let mut row = working_item();
            unlink_sessions(&mut row, &args, &json!({"session":"ses_one","name":"One"}), 3);
            let item = Item::read("usr_you", &row).unwrap();
            assert!(item.sessions.is_empty());
            assert_eq!(item.status, "in-progress");
            assert_eq!(item.events().last().unwrap()["kind"], "stopped");
        }
    }
}
