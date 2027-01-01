//! The list kept from what changed is the list made again from scratch (#5263). A stand-in for
//! the coding agents' store (`Stand`) holds the conversations' headers, which run and what's
//! asked; everything else is the real list in a scratch home. After each change, the list kept
//! from changes must say what a list started fresh on the same home says, and a change to one
//! conversation must leave every other row as it was.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use serde_json::{Map, Value, json};
use tokio::sync::watch;

use super::{LocalSessions, SessionCatalog};
use crate::{
    AgentAsk, AgentListedRow, AgentListingRead, AgentSessionRead, AgentSessionRow,
    AgentSessionSource, AgentWaiting, Engine,
};

/// Stand has no backing files. Use the ordinary fallback watcher without
/// registering native roots for every list and every comparison copy. Send
/// edits directly, before a poll could supply one. The live bot-link test
/// below still exercises native file delivery.
fn from_store(engine: Engine) -> LocalSessions {
    let files = super::WatchHub::new(Duration::ZERO, Duration::from_secs(60), true);
    LocalSessions::with_watches(engine, files)
}

/// The coding agents' store, as the list reads it.
struct Stand {
    headers: Mutex<BTreeMap<String, Arc<Map<String, Value>>>>,
    running: watch::Sender<Arc<BTreeSet<String>>>,
    waiting: watch::Sender<Arc<Vec<AgentWaiting>>>,
}

impl Stand {
    fn new() -> Self {
        Self {
            headers: Mutex::default(),
            running: watch::channel(Arc::default()).0,
            waiting: watch::channel(Arc::default()).0,
        }
    }

    fn write(&self, header: Value) {
        let header = header.as_object().unwrap().clone();
        let id = header["id"].as_str().unwrap().to_owned();
        self.headers.lock().unwrap().insert(id, Arc::new(header));
    }

    fn remove(&self, id: &str) {
        self.headers.lock().unwrap().remove(id);
    }

    fn run(&self, id: &str, on: bool) {
        self.running.send_modify(|running| {
            let running = Arc::make_mut(running);
            if on { running.insert(id.to_owned()) } else { running.remove(id) };
        });
    }

    fn ask(&self, session: Option<&str>) {
        self.waiting.send_replace(Arc::new(
            session
                .map(|session| AgentWaiting {
                    id: format!("per_{session}"),
                    session: session.to_owned(),
                    at: 1_700_000_500_000,
                    ask: AgentAsk::Question,
                })
                .into_iter()
                .collect(),
        ));
    }
}

impl AgentSessionSource for Stand {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async move {
            Ok(self.listed().into_iter().map(|row| AgentSessionRow { header: row.header.as_ref().clone(), running: row.running }).collect())
        })
    }

    fn listing(&self) -> AgentListingRead<'_> {
        Box::pin(async move { Ok(self.listed()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> crate::AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move { Ok(self.headers.lock().unwrap().get(id).map(|header| header.as_ref().clone())) })
    }

    fn update<'a>(&'a self, id: &'a str, patch: crate::AgentSessionPatch) -> crate::AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            let mut headers = self.headers.lock().unwrap();
            Ok(headers.get_mut(id).map(|header| {
                let header = Arc::make_mut(header);
                header.extend(patch.title.map(|title| ("title".to_owned(), title.into())));
                header.extend(patch.metadata.map(|metadata| ("metadata".to_owned(), metadata.into())));
                header.clone()
            }))
        })
    }

    fn running_changes(&self) -> Option<watch::Receiver<Arc<BTreeSet<String>>>> {
        Some(self.running.subscribe())
    }

    fn waiting(&self) -> Option<watch::Receiver<Arc<Vec<AgentWaiting>>>> {
        Some(self.waiting.subscribe())
    }
}

impl Stand {
    /// (Newest id first: a listing isn't always in the order of its ids, as OpenCode's older
    /// conversations come after the agents' own.)
    fn listed(&self) -> Vec<AgentListedRow> {
        let running = self.running.borrow().clone();
        self.headers
            .lock()
            .unwrap()
            .iter()
            .rev()
            .map(|(id, header)| AgentListedRow { header: header.clone(), running: running.contains(id) })
            .collect()
    }
}

fn header(id: &str, title: &str, directory: &str, more: Value) -> Value {
    let mut header = json!({
        "id": id, "title": title, "location": {"directory": directory},
        "time": {"created": 1_700_000_000_000u64, "activity": 1_700_000_100_000u64},
    });
    for (key, value) in more.as_object().unwrap() {
        header[key] = value.clone();
    }
    header
}

/// The list as its route answers it in full, but for where it is (`at`).
fn said(catalog: &SessionCatalog) -> Value {
    let mut answer = catalog.0.as_ref().unwrap().answer(None, |_| true);
    answer.as_object_mut().unwrap().remove("at");
    answer
}

/// Until the list says what `holds` asks of it (a few seconds at most).
async fn until(list: &LocalSessions, what: &str, holds: impl Fn(&SessionCatalog) -> bool) -> SessionCatalog {
    let mut changes = list.snapshot.clone();
    let waited = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let catalog = list.catalog();
            if catalog.is_listed() && catalog.pending().is_empty() && holds(&catalog) {
                return catalog;
            }
            if changes.changed().await.is_err() {
                panic!("the list stopped");
            }
        }
    })
    .await;
    waited.unwrap_or_else(|_| panic!("the list never said {what}: {:#}", said(&list.catalog())))
}

/// What a list started fresh on the same home says, once it holds `holds`: on a copy of it, as a
/// box has one list for its home. (On the home itself, the fresh list keeps its own copy there as
/// it stops, after the test has gone on: the list under test once read that back, seq 1 for 2.)
async fn fresh(engine: &Engine, what: &str, holds: impl Fn(&SessionCatalog) -> bool) -> Value {
    let copy = tempfile::tempdir().unwrap();
    copy_folder(&engine.home, copy.path());
    let source = engine.agent_sessions.get().expect("the coding agents' store").clone();
    let engine = Engine::new(copy.path().to_owned(), Default::default()).unwrap().with_agent_sessions(source);
    let list = from_store(engine);
    said(&until(&list, what, holds).await)
}

/// (A file the running list replaces meanwhile is gone by the time it's copied: its new one is.)
fn copy_folder(from: &std::path::Path, to: &std::path::Path) {
    let gone = |error: &std::io::Error| error.kind() == std::io::ErrorKind::NotFound;
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => copy_folder(&entry.path(), &target),
            Ok(_) => match std::fs::copy(entry.path(), target) {
                Err(error) if gone(&error) => {}
                copied => { copied.unwrap(); }
            },
            Err(error) if gone(&error) => {}
            Err(error) => panic!("{error}"),
        }
    }
}

fn seqs(catalog: &SessionCatalog) -> BTreeMap<String, u64> {
    catalog.rows().map(|(id, row)| (id.to_owned(), row.seq())).collect()
}

/// Which rows changed between two lists.
fn moved(before: &SessionCatalog, after: &SessionCatalog) -> BTreeSet<String> {
    let (before, after) = (seqs(before), seqs(after));
    after
        .iter()
        .filter(|(id, seq)| before.get(*id) != Some(seq))
        .map(|(id, _)| id.clone())
        .chain(before.keys().filter(|id| !after.contains_key(*id)).cloned())
        .collect()
}

/// The news of a turn's end is held back for good here (`Stand` tells no events): the row that says
/// a turn ended says why it stopped, in the same change.
#[tokio::test]
async fn a_row_never_says_a_failed_turn_ended_without_why() {
    for why in ["limit", "error"] {
        let home = tempfile::tempdir().unwrap();
        let stand = Arc::new(Stand::new());
        stand.write(header("ses_work", "Exports", "/scratch/chat", json!({})));
        stand.run("ses_work", true);
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(stand.clone());
        let list = from_store(engine);
        until(&list, "it runs", |list| list.rows().any(|(_, row)| row.flag("running"))).await;
        let at = crate::disk::now();
        stand.write(header("ses_work", "Exports", "/scratch/chat", json!({
            "outcome": "failed", "stoppedOn": why, "time": {"created": 1_700_000_000_000u64, "activity": at, "idle": at},
        })));
        stand.run("ses_work", false);
        let ended = until(&list, "it ended", |list| list.rows().any(|(_, row)| row.fact("unread").is_some() && !row.flag("running"))).await;
        let row = ended.rows().next().unwrap().1;
        assert_eq!(row.fact("blocked"), Some(&json!(why)));
        assert!(row.failed());
    }
}

#[tokio::test]
async fn the_list_kept_from_changes_is_the_list_made_again_and_changes_only_what_changed() {
    let home = tempfile::tempdir().unwrap();
    let write = |path: &str, value: Value| {
        let file = home.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, serde_json::to_vec(&value).unwrap()).unwrap();
    };
    write("box/projects.json", json!({"projects": [{"directory": "/work/app", "name": "App"}]}));
    let stand = Arc::new(Stand::new());
    stand.write(header("ses_chat", "A chat", "/scratch/chat", json!({})));
    stand.write(header("ses_lead", "The lead", "/work/app", json!({})));
    stand.write(header("ses_help", "A helper", "/work/app", json!({"parentID": "ses_lead"})));
    stand.write(header("ses_done", "Put away", "/work/app", json!({"metadata": {"kuvo.archived": true}})));
    for n in 0..12 {
        stand.write(header(&format!("ses_more{n:02}"), &format!("More {n}"), "/work/app", json!({
            "time": {"created": 1_700_000_000_000u64, "activity": 1_700_000_000_000u64 + n},
        })));
    }
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(stand.clone());
    let list = from_store(engine.clone());
    let first = until(&list, "every conversation", |list| list.rows().count() == 16).await;
    assert_eq!(said(&first), fresh(&engine, "every conversation", |list| list.rows().count() == 16).await);

    // A title written again: that row alone.
    stand.write(header("ses_chat", "A chat, renamed", "/scratch/chat", json!({})));
    list.refresh();
    let renamed = until(&list, "the new title", |list| list.title("ses_chat") == Some("A chat, renamed")).await;
    assert_eq!(moved(&first, &renamed), BTreeSet::from(["ses_chat".to_owned()]));
    // Kept on disk as it is now when asked (before the computer stops), not only every few seconds.
    list.flush().await;
    let kept = super::load(home.path()).await.unwrap();
    assert_eq!(kept.seq, renamed.revision().unwrap().seq);
    assert_eq!(kept.sessions["ses_chat"].facts.extra["title"], "A chat, renamed");
    assert_eq!(said(&renamed), fresh(&engine, "the new title", |list| list.title("ses_chat") == Some("A chat, renamed")).await);

    // A subagent at work: its lead is at work through it, and lists it.
    stand.run("ses_help", true);
    let helping = until(&list, "the lead at work", |list| list.running("ses_lead")).await;
    assert_eq!(moved(&renamed, &helping), BTreeSet::from(["ses_help".to_owned(), "ses_lead".to_owned()]));
    assert_eq!(said(&helping)["sessions"]["ses_lead"]["subagents"], json!(["ses_help"]));
    assert_eq!(said(&helping), fresh(&engine, "the lead at work", |list| list.running("ses_lead")).await);

    // The subagent asks: its lead waits on you through it.
    stand.ask(Some("ses_help"));
    let asking = until(&list, "the lead asking", |list| list.row("ses_lead").is_some_and(|row| row.fact("asked").is_some())).await;
    assert_eq!(said(&asking)["needsYou"], json!([{"session": "ses_lead", "asks": {"kind": "question", "summary": "has a question for you"}}]));
    assert_eq!(said(&asking), fresh(&engine, "the lead asking", |list| list.row("ses_lead").is_some_and(|row| row.fact("asked").is_some())).await);

    // Answered, the subagent done; a conversation put away, one gone, one new.
    stand.ask(None);
    stand.run("ses_help", false);
    stand.write(header("ses_chat", "A chat, renamed", "/scratch/chat", json!({"metadata": {"kuvo.archived": true}})));
    stand.remove("ses_more00");
    stand.write(header("ses_new", "Just begun", "/work/app", json!({"time": {"created": 1_700_000_200_000u64, "activity": 1_700_000_200_000u64}})));
    list.refresh();
    let settled = |list: &SessionCatalog| {
        list.row("ses_new").is_some()
            && list.row("ses_more00").is_none()
            && !list.running("ses_lead")
            && list.row("ses_lead").is_some_and(|row| row.fact("asked").is_none())
            && list.row("ses_chat").is_some_and(|row| row.flag("archived"))
    };
    let later = until(&list, "the changes made", settled).await;
    let answer = said(&later);
    assert_eq!(answer["archivedGroups"].as_array().unwrap().len(), 2, "{answer:#}");
    assert_eq!(answer["projects"]["/work/app"]["total"], 13);
    assert_eq!(answer["projects"]["/work/app"]["shown"][0], "ses_new");
    assert_eq!(answer, fresh(&engine, "the changes made", settled).await);

    // The project renamed: every row's filing is read again.
    write("box/projects.json", json!({"projects": [{"directory": "/work/app", "name": "The app"}]}));
    list.refresh();
    let named = |list: &SessionCatalog| list.project_name("/work/app") == Some("The app");
    let renamed = until(&list, "the project's new name", named).await;
    assert_eq!(moved(&later, &renamed), BTreeSet::new());
    assert_eq!(said(&renamed), fresh(&engine, "the project's new name", named).await);
}

/// Kuvo starts again: only what changed while it was stopped is a change. Every other row keeps the
/// number it had, so it's neither saved again nor sent again to whoever has it.
#[tokio::test]
async fn a_start_changes_only_the_rows_that_changed_while_it_was_stopped() {
    let home = tempfile::tempdir().unwrap();
    let stand = Arc::new(Stand::new());
    let ran = |title: &str, model: &str| header("ses_ran", title, "/scratch/ran", json!({
        "time": {"created": 1_700_000_000_000u64, "activity": 1_700_000_100_000u64, "idle": 1_700_000_100_000u64},
        "model": {"providerID": "claude-code", "id": model},
    }));
    stand.write(ran("Has run", "opus"));
    stand.write(header("ses_new", "Never run", "/scratch/new", json!({"model": {"providerID": "openai", "id": "gpt"}})));
    stand.write(header("ses_bot", "A bot", "/scratch/bot", json!({
        "metadata": {"kuvo": {"bot": "bot_lead"}}, "model": {"providerID": "claude-code", "id": "opus"},
    })));
    stand.write(header("ses_help", "A helper", "/scratch/ran", json!({"parentID": "ses_ran", "model": {"providerID": "auto", "id": "auto"}})));
    stand.write(header("ses_chat", "A chat", "/scratch/chat", json!({})));
    let start = || from_store(Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(stand.clone()));
    let list = start();
    let before = until(&list, "every conversation", |list| list.rows().count() == 5).await;
    let model = before.bot_model("ses_bot").cloned();
    assert_eq!(model.as_ref().unwrap()["id"], "opus");
    list.flush().await;
    drop(list);

    stand.write(header("ses_chat", "Renamed meanwhile", "/scratch/chat", json!({})));
    let list = start();
    let after = until(&list, "the new title", |list| list.title("ses_chat") == Some("Renamed meanwhile")).await;
    assert_eq!(moved(&before, &after), BTreeSet::from(["ses_chat".to_owned()]));
    assert_eq!(after.bot_model("ses_bot").cloned(), model, "and what isn't kept is read again");

    // The bot's conversation switched: whoever follows its model hears of it, though its row says the same.
    let mut heard = list.clone();
    heard.listed.mark_unchanged();
    stand.write(header("ses_bot", "A bot", "/scratch/bot", json!({
        "metadata": {"kuvo": {"bot": "bot_lead"}}, "model": {"providerID": "claude-code", "id": "sonnet"},
    })));
    list.refresh();
    assert!(tokio::time::timeout(Duration::from_secs(10), heard.changed_beyond_moments()).await.unwrap());
    let switched = until(&list, "the bot's new model", |list| list.bot_model("ses_bot").is_some_and(|model| model["id"] == "sonnet")).await;
    assert_eq!(moved(&after, &switched), BTreeSet::new());
}

/// Every chat has a folder of its own, and they're one group, newest first: "Chats". Projects keep
/// a group each.
#[tokio::test]
async fn archived_chats_in_folders_of_their_own_are_one_group() {
    let home = tempfile::tempdir().unwrap();
    let stand = Arc::new(Stand::new());
    let archived = |id: &str, directory: &str, at: u64| {
        stand.write(header(id, id, directory, json!({
            "metadata": {"kuvo.archived": true}, "time": {"created": at, "activity": at},
        })));
    };
    for n in 0..9u64 {
        archived(&format!("ses_chat{n}"), &format!("/scratch/chat{n}"), 1_700_000_000_000 + n);
    }
    let projects = json!({"projects": [{"directory": "/work/app", "name": "App"}, {"directory": "/work/site", "name": "Site"}]});
    std::fs::create_dir_all(home.path().join("box")).unwrap();
    std::fs::write(home.path().join("box/projects.json"), projects.to_string()).unwrap();
    archived("ses_app", "/work/app", 1_600_000_000_002);
    archived("ses_site", "/work/site", 1_600_000_000_001);
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(stand);
    let groups = fresh(&engine, "every archived one", |list| list.rows().filter(|(_, row)| row.flag("archived")).count() == 11).await;
    assert_eq!(groups["archivedGroups"], json!([
        {"directory": "", "kind": "chat", "title": "Chats", "sessions": (0..9).rev().map(|n| format!("ses_chat{n}")).collect::<Vec<_>>()},
        {"directory": "/work/app", "kind": "project", "title": "App", "sessions": ["ses_app"]},
        {"directory": "/work/site", "kind": "project", "title": "Site", "sessions": ["ses_site"]},
    ]));
}

/// Every row says what to call it, and Chats and Pinned come in the order they show, cut at six:
/// with none, with just six, with one more, and as rows are pinned, archived and filed elsewhere.
/// The title and the name someone gave stay what they are (none).
#[tokio::test]
async fn rows_are_named_and_chats_and_pinned_are_cut_in_the_order_they_show() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("box")).unwrap();
    std::fs::write(
        home.path().join("box/projects.json"),
        serde_json::to_vec(&json!({"projects": [{"directory": "/work/app", "name": "App"}, {"directory": "/work/garden"}]})).unwrap(),
    )
    .unwrap();
    let stand = Arc::new(Stand::new());
    stand.write(header("ses_app", "In a project", "/work/app", json!({})));
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(stand.clone());
    let list = from_store(engine.clone());
    let listed = |id: &'static str| move |list: &SessionCatalog| list.row(id).is_some();

    // None of either yet: said so, not left out.
    let first = said(&until(&list, "the project's session", listed("ses_app")).await);
    assert_eq!(first["chats"], json!({"shown": [], "total": 0}));
    assert_eq!(first["pinned"], json!({"shown": [], "total": 0}));
    assert_eq!(first["projects"]["/work/app"]["displayName"], "App");
    assert_eq!(first["projects"]["/work/garden"]["displayName"], "garden");
    assert_eq!(first["projects"]["/work/garden"].get("name"), None);

    // Six chats (two as new as each other: by id), one without a title: all shown, nothing more.
    let at = |activity: u64, more: Value| {
        let mut fields = json!({"time": {"created": 1_700_000_000_000u64, "activity": 1_700_000_000_000u64 + activity}});
        fields.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        fields
    };
    for (n, activity) in [(1, 10), (2, 20), (3, 30), (4, 40), (5, 50), (6, 50)] {
        stand.write(header(&format!("ses_chat{n}"), &format!("Chat {n}"), "/scratch/chat", at(activity, json!({}))));
    }
    let mut untitled = header("ses_chat3", "", "/scratch/chat", at(30, json!({})));
    untitled.as_object_mut().unwrap().remove("title");
    stand.write(untitled);
    list.refresh();
    let six = until(&list, "six chats", |list| (1..=6).all(|n| list.row(&format!("ses_chat{n}")).is_some())).await;
    let answer = said(&six);
    assert_eq!(answer["chats"], json!({
        "shown": ["ses_chat5", "ses_chat6", "ses_chat4", "ses_chat3", "ses_chat2", "ses_chat1"],
        "total": 6, "updated": 1_700_000_000_050u64,
    }));
    assert_eq!(answer["sessions"]["ses_chat3"]["displayTitle"], "New Session");
    assert_eq!(answer["sessions"]["ses_chat3"].get("title"), None, "its own title is still none");
    assert_eq!(answer["sessions"]["ses_chat4"]["displayTitle"], "Chat 4");
    assert_eq!(six.title("ses_chat3"), None);

    // A seventh, pinned and the oldest: first in Chats, and one is left for "Show more". Pinned
    // has it and the project's pinned one, newest first; an archived one is in neither.
    let pinned = |activity: u64| at(activity, json!({"metadata": {"kuvo.pinned": true}}));
    stand.write(header("ses_chat0", "Kept at hand", "/scratch/chat", pinned(1)));
    stand.write(header("ses_app", "In a project", "/work/app", pinned(5)));
    stand.write(header("ses_gone", "Put away", "/scratch/chat", at(90, json!({"metadata": {"kuvo.pinned": true, "kuvo.archived": true}}))));
    list.refresh();
    let mixed = |list: &SessionCatalog| {
        list.row("ses_chat0").is_some() && list.row("ses_gone").is_some()
            && list.row("ses_app").is_some_and(|row| row.flag("pinned"))
    };
    let seven = until(&list, "the pinned ones", mixed).await;
    let answer = said(&seven);
    assert_eq!(answer["chats"], json!({
        "shown": ["ses_chat0", "ses_chat5", "ses_chat6", "ses_chat4", "ses_chat3", "ses_chat2"],
        "total": 7, "updated": 1_700_000_000_050u64, "more": {"cursor": "s5000.0", "count": 1},
    }));
    assert_eq!(answer["pinned"], json!({
        "shown": ["ses_app", "ses_chat0"], "total": 2, "updated": 1_700_000_000_005u64,
    }));
    assert_eq!(answer, fresh(&engine, "the pinned ones", mixed).await);

    // Its cursor gives them all.
    let snapshot = list.snapshot.borrow().clone().unwrap();
    let (shown, _) = super::parse_cursor("s5000.0", 's').unwrap();
    let all = super::cut_list(snapshot.sessions.cut(super::CutList::Chats), shown);
    assert_eq!(all["shown"], json!(["ses_chat0", "ses_chat5", "ses_chat6", "ses_chat4", "ses_chat3", "ses_chat2", "ses_chat1"]));
    assert_eq!(all.get("more"), None);

    // One archived and the pinned one gone: six again, with nothing more.
    stand.write(header("ses_chat6", "Chat 6", "/scratch/chat", at(50, json!({"metadata": {"kuvo.archived": true}}))));
    stand.remove("ses_chat0");
    list.refresh();
    let fewer = |list: &SessionCatalog| list.row("ses_chat0").is_none() && list.row("ses_chat6").is_some_and(|row| row.flag("archived"));
    let answer = said(&until(&list, "fewer chats", fewer).await);
    assert_eq!(answer["chats"]["shown"], json!(["ses_chat5", "ses_chat4", "ses_chat3", "ses_chat2", "ses_chat1"]));
    assert_eq!(answer["chats"]["total"], 5);
    assert_eq!(answer["pinned"]["shown"], json!(["ses_app"]));
}

#[tokio::test]
async fn read_only_helpers_name_the_conversation_to_write_to() {
    let home = tempfile::tempdir().unwrap();
    let stand = Arc::new(Stand::new());
    stand.write(header("ses_lead", "#5386: newer app vs older box", "/work/app", json!({})));
    for (id, parent) in [("ses_help", "ses_lead"), ("ses_orphan", "ses_missing")] {
        stand.write(header(id, "Helper", "/work/app", json!({
            "parentID": parent, "metadata": {"kuvo": {"messages": {"via": "none", "note": "Old adapter note"}}}
        })));
    }
    stand.write(header("ses_unlinked", "Helper", "/work/app", json!({
        "metadata": {"kuvo": {"messages": {"via": "none", "note": "Old adapter note"}}}
    })));
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap().with_agent_sessions(stand.clone());
    let list = from_store(engine);
    let first = until(&list, "the helpers", |list| list.rows().count() == 4).await;
    let answer = said(&first);
    assert_eq!(answer["sessions"]["ses_help"]["messages"], json!({
        "via": "none", "note": "This is a helper of “#5386: newer app vs older box”. Write to it there instead."
    }));
    assert_eq!(answer["sessions"]["ses_orphan"]["messages"], json!({
        "via": "none", "note": "This helper doesn't take messages."
    }));
    assert_eq!(answer["sessions"]["ses_unlinked"]["messages"], json!({
        "via": "none", "note": "This helper doesn't take messages."
    }));
    stand.write(header("ses_lead", "Renamed", "/work/app", json!({})));
    list.refresh();
    let renamed = until(&list, "the renamed parent", |list| list.title("ses_lead") == Some("Renamed")).await;
    assert_eq!(said(&renamed)["sessions"]["ses_help"]["messages"]["note"],
        "This is a helper of “Renamed”. Write to it there instead.");
    stand.write(header("ses_help", "Helper", "/work/app", json!({
        "parentID": "ses_lead", "metadata": {"kuvo": {"messages": {"via": "direct"}}}
    })));
    list.refresh();
    let direct = until(&list, "direct messages", |list| list.row("ses_help")
        .and_then(|row| row.fact("messages")).is_some_and(|messages| messages["via"] == "direct")).await;
    assert_eq!(said(&direct)["sessions"]["ses_help"]["messages"], json!({"via": "direct"}));
}

/// Every row says whether it's at work by the box's one rule (#5606, #5751): a subagent while its
/// own turn runs under its lead's, or while its agent keeps it going in the background, whatever
/// its lead does, and not once its lead's turn has ended though its own end was missed; a lead
/// while its turn runs or a subagent of it is at work. Never while only a command one of them left
/// running goes on (#5633): it's still `running`, as what waits for all of it to end reads it, and
/// the command is in its Processes.
#[tokio::test]
async fn a_subagents_row_says_at_work_by_the_one_rule_and_never_for_a_command_it_left_running() {
    let home = tempfile::tempdir().unwrap();
    let write = |path: &str, value: Value| {
        let file = home.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, serde_json::to_vec(&value).unwrap()).unwrap();
    };
    write("box/projects.json", json!({"projects": [{"directory": "/work/app", "name": "App"}]}));
    let stand = Arc::new(Stand::new());
    stand.write(header("ses_lead", "The lead", "/work/app", json!({})));
    stand.write(header("ses_help", "A helper", "/work/app", json!({"parentID": "ses_lead"})));
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(stand.clone());
    let list = from_store(engine.clone());
    let marks = |list: &SessionCatalog, id: &str| {
        let row = list.row(id).unwrap();
        (row.fact("atWork").cloned(), row.flag("running"))
    };
    // (The subagent's marks, and its lead's.)
    let holds = |help: (bool, bool), lead: (bool, bool)| move |list: &SessionCatalog| {
        list.row("ses_help").is_some() && list.row("ses_lead").is_some()
            && marks(list, "ses_help") == (Some(json!(help.0)), help.1)
            && marks(list, "ses_lead") == (Some(json!(lead.0)), lead.1)
    };
    until(&list, "neither at work", holds((false, false), (false, false))).await;

    // Its own turn runs under its lead's: at work.
    stand.run("ses_lead", true);
    stand.run("ses_help", true);
    let working = until(&list, "the subagent at work", holds((true, true), (true, true))).await;
    assert_eq!(said(&working), fresh(&engine, "the subagent at work", holds((true, true), (true, true))).await);

    // Its turn ends and a command it left running goes on: running, and not at work.
    let now = crate::disk::now();
    stand.run("ses_help", false);
    write("run/work/background/bridge.ses_help.json", json!({"commands": [{"id": "shl_dev", "command": "npm run dev", "started": now}]}));
    list.refresh();
    let holding = until(&list, "the subagent only holding a command", holds((false, true), (true, true))).await;
    assert_eq!(said(&holding), fresh(&engine, "the subagent only holding a command", holds((false, true), (true, true))).await);

    // The lead's turn ends too: the subagent's command doesn't make the lead at work (#5633).
    stand.run("ses_lead", false);
    list.refresh();
    let left = until(&list, "the lead not at work for its subagent's command", holds((false, true), (false, true))).await;
    assert_eq!(said(&left), fresh(&engine, "the lead not at work for its subagent's command", holds((false, true), (false, true))).await);

    // Nor does a command the lead left running itself (#5751).
    std::fs::remove_file(home.path().join("run/work/background/bridge.ses_help.json")).ok();
    write("run/work/background/bridge.ses_lead.json", json!({"commands": [{"id": "shl_watch", "command": "sleep 600", "started": now}]}));
    list.refresh();
    until(&list, "the lead not at work for its own command", holds((false, false), (false, true))).await;

    // Its agent keeps it going in the background: at work, though its lead's turn has ended, and
    // so is its lead.
    std::fs::remove_file(home.path().join("run/work/background/bridge.ses_help.json")).ok();
    write("run/work/background/bridge.ses_lead.json", json!({"subagents": [{"id": "ses_help", "since": now}]}));
    list.refresh();
    until(&list, "the subagent at work in the background", holds((true, false), (true, true))).await;

    // Its end was missed (its turn still said to run) once its lead's turn ended: not at work.
    std::fs::remove_file(home.path().join("run/work/background/bridge.ses_lead.json")).unwrap();
    stand.run("ses_help", true);
    list.refresh();
    until(&list, "a missed end no longer at work", holds((false, true), (false, true))).await;
}

/// A stalled session's row says so from `run/work/stalls.json`, in the box's words, and clears
/// when the stall does.
#[tokio::test]
async fn a_stalled_row_carries_the_stalled_fact_and_clears_it_after() {
    let home = tempfile::tempdir().unwrap();
    let write = |path: &str, value: Value| {
        let file = home.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, serde_json::to_vec(&value).unwrap()).unwrap();
    };
    write("box/projects.json", json!({"projects": [{"directory": "/work/app", "name": "App"}]}));
    let stand = Arc::new(Stand::new());
    stand.write(header("ses_stuck", "Stuck one", "/work/app", json!({})));
    stand.run("ses_stuck", true);
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_sessions(stand.clone());
    let list = from_store(engine.clone());
    until(&list, "the session listed", |list| {
        list.row("ses_stuck").is_some_and(|row| row.fact("atWork") == Some(&json!(true)))
    })
    .await;
    let stall = json!({
        "ses_stuck": {
            "reason": "noOutput",
            "since": 1_700_000_000_000u64,
            "at": 1_700_000_600_000u64,
            "command": "find ~ -name x",
            "commandId": "shl_1",
            "words": "Stuck: command has no new output"
        }
    });
    write("run/work/stalls.json", stall.clone());
    list.refresh();
    let shown = until(&list, "the stalled row", |list| {
        list.row("ses_stuck").and_then(|row| row.fact("stalled")) == Some(&stall["ses_stuck"])
    })
    .await;
    assert_eq!(
        said(&shown),
        fresh(&engine, "the stalled row", |list| {
            list.row("ses_stuck").and_then(|row| row.fact("stalled")) == Some(&stall["ses_stuck"])
        })
        .await
    );
    write("run/work/stalls.json", json!({}));
    list.refresh();
    until(&list, "the row clear again", |list| {
        list.row("ses_stuck").is_some_and(|row| row.fact("stalled").is_none())
    })
    .await;
}

/// The bot's first header can arrive before its descriptor. Only its
/// own conversation is a bot, even when its work carries the same bot ID.
#[tokio::test]
async fn a_bots_own_conversation_and_its_delegated_work_are_distinct() {
    let home = tempfile::tempdir().unwrap();
    let stand = Arc::new(Stand::new());
    stand.write(header("ses_lead", "Lead", "/work/app", json!({
        "metadata":{"kuvo":{"bot":"bot_lead"}}
    })));
    stand.write(header("ses_work", "Work", "/work/app", json!({
        "metadata":{"kuvo":{"by":{"bot":"bot_lead"},"startedBy":"ses_lead"}}
    })));
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(stand);
    let list = from_store(engine);
    let catalog = until(&list, "the bot and its work", |list| list.row("ses_work").is_some()).await;
    assert_eq!(catalog.row("ses_lead").unwrap().kind(), "bot");
    assert_eq!(said(&catalog)["chats"]["shown"], json!(["ses_work"]));
}

/// A session made to take part in a group chat is in none of the lists, but its row is there to
/// open and to find. One that was there before and only joined one stays where it was. Once the group
/// chat is deleted, it's listed as any other.
#[tokio::test]
async fn a_session_made_for_a_group_chat_is_in_no_list() {
    let home = tempfile::tempdir().unwrap();
    let origin = kuvo_protocol::group_chats::GroupChatRef { host: "A".into(), id: "group_chat_a".parse().unwrap() };
    let other = kuvo_protocol::group_chats::GroupChatRef { host: "B".into(), ..origin.clone() };
    let made = json!({"metadata":{"kuvo":{"groupChatAdmission":"receipt", "groupChatOrigin":origin}}});
    std::fs::create_dir_all(home.path().join("agents")).unwrap();
    let stand = Arc::new(Stand::new());
    stand.write(header("ses_own", "Mine", "/work/app", json!({})));
    stand.write(header("ses_made", "Neon", "/work/app", made));
    stand.write(header("ses_old", "Neon", "/work/app", json!({"metadata":{"kuvo":{"groupChatAdmission":"old"}}})));
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(stand);
    let list = from_store(engine.clone());
    let catalog = until(&list, "both rows", |list| list.row("ses_own").is_some() && list.row("ses_made").is_some()).await;
    assert_eq!((catalog.row("ses_made").unwrap().flag("groupChat"), catalog.row("ses_own").unwrap().fact("groupChat")), (true, None));
    assert_eq!((&said(&catalog)["chats"]["shown"], &said(&catalog)["chats"]["total"]), (&json!(["ses_own"]), &json!(1)));

    let names = kuvo_protocol::group_chats::PartingTitle::new("Neon", "Website launch").unwrap();
    // Deleting another chat it was invited to must leave it hidden for its own.
    assert!(engine.outlives_group_chat("ses_made", &other, None).await.is_ok());
    // An older host sends no names. A replay after updating doesn't rename a listed session.
    assert!(engine.outlives_group_chat("ses_old", &origin, None).await.is_ok());
    for id in ["ses_own", "ses_made", "ses_made", "ses_old"] {
        assert!(engine.outlives_group_chat(id, &origin, Some(&names)).await.is_ok());
    }
    list.refresh();
    let catalog = until(&list, "they're chats of their own", |list| {
        ["ses_made", "ses_old"].iter().all(|id| list.row(id).is_some_and(|row| !row.flag("groupChat")))
    }).await;
    assert_eq!(said(&catalog)["chats"]["total"], json!(3));
    assert_eq!(catalog.title("ses_old"), Some("Neon"));
    assert_eq!(catalog.title("ses_made"), Some("Neon · Website launch"));
    assert_eq!(catalog.title("ses_own"), Some("Mine"));
}

#[tokio::test]
async fn a_saved_bot_link_reclassifies_a_live_chat_and_prevents_moving_it_into_a_project() {
    let home = tempfile::tempdir().unwrap();
    let stand = Arc::new(Stand::new());
    let info = header("ses_lead", "Lead", "/former/workspace", json!({}));
    let session = serde_json::from_value(info.clone()).unwrap();
    stand.write(info);
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(stand);
    let list = LocalSessions::start(engine.clone());
    until(&list, "initial chat", |list| list.row("ses_lead").is_some_and(|row| row.kind() == "chat")).await;
    let bot = home.path().join("bots/bot_lead");
    std::fs::create_dir_all(&bot).unwrap();
    std::fs::write(bot.join("bot.json"), br#"{"kuvo":1,"id":"bot_lead","name":"Lead"}"#).unwrap();
    std::fs::write(bot.join("session"), "ses_lead\n").unwrap();
    assert!(matches!(crate::start_session::standalone_chat(&engine, &session).await, Ok(false)));
    until(&list, "linked bot", |list| list.row("ses_lead").is_some_and(|row| row.kind() == "bot")).await;
}
