//! The merged list kept by a follower, change after change, is the list `View::sidebar` makes
//! whole, and a change of this computer's rows alone isn't made whole again (#5346).

use serde_json::{Value, json};

use super::*;
use crate::{
    directory::{Member, PreparedRelease, Roster},
    session::ComputerKind,
    setup_lists::{BridgeAdmission, controlled_reader},
};

const NOW: Millis = 1_800_000_000_000;
const PEER: ComputerKey = [2; 32];

fn facts(kind: &str, title: &str, more: Value) -> Value {
    let mut facts = json!({"kind": kind, "directory": "/work/app", "created": 1, "updated": 2, "title": title});
    facts.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    facts
}

fn here(kind: &str, title: &str, more: Value) -> Arc<LocalSession> {
    Arc::new(serde_json::from_value(json!({"facts": facts(kind, title, more), "place": "bridge"})).unwrap())
}

fn there(id: &str, title: &str, more: Value) -> Arc<Session> {
    Arc::new(Session {
        id: id.into(),
        facts: serde_json::from_value(facts("chat", title, more)).unwrap(),
        actions: vec![SessionAction::Open, SessionAction::Manage],
        has_run: None,
        agent: None,
    })
}

fn project(name: &str, total: u64) -> ProjectFacts {
    serde_json::from_value(json!({"name": name, "asking": 0, "working": 0, "shown": [], "total": total})).unwrap()
}

/// What a follower holds after taking `next`, as an app takes each line.
fn take(told: &mut BTreeMap<String, Facts>, merged: &MergedList, next: Next) {
    match next {
        Next::Unlisted => panic!("the list is there"),
        Next::Same => {}
        Next::Whole => *told = merged.line().unwrap().sessions.clone(),
        Next::Changed { sessions, gone } => {
            told.extend(sessions);
            for id in gone {
                told.remove(&id);
            }
        }
    }
}

/// The list kept and told is the list made whole: every field, and every row.
fn holds(merged: &MergedList, told: &BTreeMap<String, Facts>, view: &View) {
    let whole = view.sidebar(NOW).unwrap();
    assert_eq!(merged.line().unwrap(), &whole);
    assert_eq!(told, &whole.sessions);
    assert_eq!(merged.waiting_counts(view, NOW), view.waiting_counts(NOW));
}

#[test]
fn one_turn_elsewhere_does_not_rebuild_five_thousand_sessions() {
    let run = tempfile::tempdir().unwrap();
    let member = Member { id: None, key: PEER, address: None, name: "Lab".into(), kind: ComputerKind::Machine };
    let roster = Roster { here: Some([1; 32]), main: Some([1; 32]), name: "Here".into(), members: vec![member] };
    let bridge = BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "fixture".into() }, local_trial: false };
    let (reader, _published) = controlled_reader(run.path().to_owned(), roster, bridge, NOW);
    let mut view = (*reader.view()).clone();
    let list = LocalList { epoch: "here".into(), seq: 1, needs_you: Some(vec![]), ..LocalList::default() };
    view.local = Arc::new(Local { list: Some(list), ..(*view.local).clone() });
    view.queue_waiting = Some(Arc::new(QueueWaiting::default()));
    let session = |n, updated, working| {
        there(&format!("ses_{n:04}"), "Review", json!({
            "kind": "project", "project": "/work/app", "updated": updated, "running": working, "atWork": working,
        }))
    };
    view.lists.insert(PEER, Arc::new(ListCopy::new(NOW, NOW, Lists {
        sessions: (0..5000).map(|n| session(n, n, false)).collect(),
        projects: vec![Project { directory: "/work/app".into(), facts: project("App", 5000) }],
        waiting: vec![], queues: vec![], catalog: Catalog::default(),
        agent_signed_in: None, accounts: None, asked: None, bots: None, pull_reason: None,
    })));
    let mut readers = [MergedList::new(Beside::BotsApart), MergedList::default()];
    for reader in &mut readers {
        assert!(matches!(reader.next(&view, NOW), Next::Whole));
    }
    let check = |reader: &MergedList, view: &View| {
        let mut fresh = MergedList::new(reader.listed);
        fresh.next(view, NOW);
        assert_eq!(reader.line(), fresh.line());
        assert_eq!(reader.waiting_counts(view, NOW).unwrap(), fresh.waiting_counts(view, NOW).unwrap());
    };
    for minute in 1..=3 {
        let copy = Arc::make_mut(view.lists.get_mut(&PEER).unwrap());
        copy.seen += 1;
        if minute != 2 {
            copy.at += 1;
            copy.value.sessions[17] = session(17, 5000 + minute, minute == 1);
        }
        for reader in &mut readers {
            CUTS.set(0);
            let next = reader.next(&view, NOW);
            if minute == 2 {
                assert_eq!(CUTS.get(), 0, "confirming a revision changes no list");
                assert!(matches!(next, Next::Same));
            } else {
                assert!(matches!(next, Next::Changed { sessions, gone }
                    if gone.is_empty() && sessions.len() == 1 && sessions.contains_key("ses_0017")));
            }
            check(reader, &view);
        }
    }
    assert_eq!(readers.each_ref().map(|reader| reader.wholes), [1, 1], "only initial construction, for the sidebar and the waiting count");

    // More than one edit at once, including a new question on a pinned child.
    let copy = Arc::make_mut(view.lists.get_mut(&PEER).unwrap());
    copy.at += 1;
    copy.value.sessions[17] = session(17, 5100, true);
    copy.value.sessions[18] = there("ses_0018", "Question", json!({
        "kind": "project", "project": "/work/app", "updated": 5101, "pinned": true,
        "line": ["ses_0017"], "asked": 5101, "unread": 5101,
    }));
    for reader in &mut readers {
        assert!(matches!(reader.next(&view, NOW), Next::Changed { sessions, .. } if sessions.len() == 2));
        check(reader, &view);
        assert_eq!(reader.wholes, 1);
    }

    // Membership and archive changes still go through the full merge.
    let copy = Arc::make_mut(view.lists.get_mut(&PEER).unwrap());
    Arc::make_mut(&mut copy.value.sessions[18]).facts.archived = Some(true);
    for reader in &mut readers {
        reader.next(&view, NOW);
        check(reader, &view);
        assert_eq!(reader.wholes, 2);
    }
}

/// Archived chats, each in a folder of its own, are one group for each computer, newest first: also
/// another computer's on an earlier Kuvo, whose rows are grouped here.
#[test]
fn archived_chats_are_one_group_for_each_computer() {
    let run = tempfile::tempdir().unwrap();
    let member = Member { id: None, key: PEER, address: None, name: "Other".into(), kind: ComputerKind::Machine };
    let roster = Roster { here: Some([1; 32]), main: Some([1; 32]), name: "Here".into(), members: vec![member] };
    let bridge = BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "fixture".into() }, local_trial: false };
    let (reader, _published) = controlled_reader(run.path().to_owned(), roster, bridge, NOW);
    let mut view = (*reader.view()).clone();
    let more = |place: &str, n: u64| json!({"directory": format!("/{place}/chat{n}"), "archived": true, "updated": n + 10});
    let mut list = LocalList { epoch: "fixture".into(), seq: 1, needs_you: Some(vec![]), ..LocalList::default() };
    for n in 0..9 {
        list.sessions.insert(format!("ses_here{n}"), here("chat", "Here", more("here", n)));
    }
    view.local = Arc::new(Local { list: Some(list.clone()), ..(*view.local).clone() });
    view.lists.insert(PEER, Arc::new(ListCopy::new(NOW, NOW, Lists {
        sessions: (0..9).map(|n| there(&format!("ses_there{n}"), "There", more("there", n))).collect(),
        projects: vec![], waiting: vec![], queues: vec![],
        catalog: Catalog::default(),
        agent_signed_in: None, accounts: None, asked: None, bots: None, pull_reason: None,
    })));
    let group = |place: &str, newest: u64| json!({
        "directory": "", "kind": "chat", "title": "Chats",
        "sessions": (0..=newest).rev().map(|n| format!("ses_{place}{n}")).collect::<Vec<_>>(),
    });
    let mut merged = MergedList::default();
    let mut told = BTreeMap::new();
    let mut said = |view: &View| {
        let next = merged.next(view, NOW);
        take(&mut told, &merged, next);
        holds(&merged, &told, view);
        serde_json::to_value(&merged.line().unwrap().archived_groups).unwrap()
    };
    assert_eq!(said(&view), json!([group("here", 8), group("there", 8)]));
    // One more put away here, told as a change.
    list.sessions.insert("ses_here9".into(), here("chat", "Here", more("here", 9)));
    list.seq += 1;
    view.local = Arc::new(Local { list: Some(list), ..(*view.local).clone() });
    assert_eq!(said(&view), json!([group("here", 9), group("there", 8)]));
}

/// A chat that moved leaves this computer's list as its move ends, which can be before its new
/// computer's list is heard with it: it stays here until then, and is never in neither.
#[test]
fn a_chat_that_moved_stays_listed_until_its_new_computer_lists_it() {
    use crate::directory::{MoveLocation, RecordScope};
    let run = tempfile::tempdir().unwrap();
    let member = Member { id: None, key: PEER, address: None, name: "Other".into(), kind: ComputerKind::Machine };
    let roster = Roster { here: Some([1; 32]), main: Some([1; 32]), name: "Here".into(), members: vec![member] };
    let bridge = BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "fixture".into() }, local_trial: false };
    let (reader, _published) = controlled_reader(run.path().to_owned(), roster, bridge, NOW);
    let mut view = (*reader.view()).clone();
    let mut list = LocalList { epoch: "fixture".into(), seq: 1, needs_you: Some(vec![]), ..LocalList::default() };
    for id in ["ses_moves", "ses_deleted"] {
        list.sessions.insert(id.into(), here("chat", "Chat", json!({"away": id == "ses_moves"})));
    }
    let (mut merged, mut told) = (MergedList::default(), BTreeMap::new());
    let mut said = |view: &View, now: Millis| {
        let next = merged.next(view, now);
        take(&mut told, &merged, next);
        assert_eq!(merged.line().unwrap(), &view.sidebar(now).unwrap());
        told.iter().map(|(id, row)| (id.clone(), row.computer.as_ref().unwrap().name.clone())).collect::<Vec<_>>()
    };
    let on = |id: &str, name: &str| (id.to_owned(), name.to_owned());
    let mut local = Local { list: Some(list.clone()), ..(*view.local).clone() };
    local.ownership.journal.insert((RecordScope::Session, "ses_moves".into()), MoveLocation { key: PEER, departed_at: Some(NOW), retiring: false });
    view.local = Arc::new(local.clone());
    assert_eq!(said(&view, NOW), [on("ses_deleted", "Here"), on("ses_moves", "Here")]);

    list.sessions.remove("ses_moves");
    list.sessions.remove("ses_deleted");
    list.seq += 1;
    let before = std::mem::replace(&mut view.local, Arc::new(Local { list: Some(list), ..local }));
    assert!(before.a_moved_one_left(&view.local));
    view.note_left(&before, NOW);
    assert_eq!(said(&view, NOW), [on("ses_moves", "Here")]);
    // Its new computer isn't heard with it: not kept for good.
    assert!(said(&view, NOW + 30_000).is_empty());

    let copy = |sessions| Arc::new(ListCopy::new(NOW, NOW, Lists {
        sessions, projects: vec![], waiting: vec![], queues: vec![], catalog: Catalog::default(),
        agent_signed_in: None, accounts: None, asked: None, bots: None, pull_reason: None,
    }));
    view.lists.insert(PEER, copy(vec![there("ses_moves", "Chat", json!({}))]));
    assert_eq!(said(&view, NOW), [on("ses_moves", "Other")]);
    // Deleted there: gone here too.
    view.forget_left(NOW);
    view.lists.insert(PEER, copy(vec![]));
    assert!(said(&view, NOW).is_empty());
}

#[test]
fn a_merged_list_kept_row_by_row_is_the_list_made_whole() {
    let run = tempfile::tempdir().unwrap();
    let member = Member { id: None, key: PEER, address: None, name: "Other".into(), kind: ComputerKind::Machine };
    let roster = Roster { here: Some([1; 32]), main: Some([1; 32]), name: "Here".into(), members: vec![member] };
    let bridge = BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "fixture".into() }, local_trial: false };
    let (reader, _published) = controlled_reader(run.path().to_owned(), roster, bridge, NOW);
    let mut view = (*reader.view()).clone();

    // This computer: 300 chats, a project of its own with a few, one archived, a subagent.
    let mut list = LocalList { epoch: "fixture".into(), seq: 1, needs_you: Some(vec![]), ..LocalList::default() };
    for n in 0..300 {
        list.sessions.insert(format!("ses_{n:04}"), here("chat", &format!("Conversation {n}"), json!({})));
    }
    for n in 0..4 {
        list.sessions.insert(format!("ses_app{n}"), here("project", &format!("App {n}"), json!({"project": "/work/app"})));
    }
    list.sessions.insert("ses_done".into(), here("chat", "Put away", json!({"archived": true})));
    list.sessions.insert("ses_help".into(), here("subagent", "Helping", json!({"parent": "ses_0001"})));
    list.projects.insert("/work/app".into(), project("App", 4));
    // An archived one of a project of its own, named as the project is.
    list.sessions.insert("ses_appold".into(), here("project", "App before", json!({"project": "/work/app", "archived": true})));
    // The other computer: a few of its own, one asking you, one archived, a project of its own
    // with a row in it, and why it can't take conversations moved to it.
    let copy = |mut rows: Vec<Arc<Session>>| {
        rows.push(there("ses_there4", "Put away there", json!({"archived": true})));
        rows.push(there("ses_there5", "Peer app", json!({"kind": "project", "directory": "/work/peer", "project": "/work/peer", "updated": 30})));
        rows.sort_by(|a, b| a.id.cmp(&b.id));
        Arc::new(ListCopy::new(NOW, NOW, Lists {
                sessions: rows,
                projects: vec![Project { directory: "/work/peer".into(), facts: project("Peer", 1) }],
                waiting: vec![serde_json::from_value(json!({"session": "ses_there2", "since": 20, "asks": {"kind": "question", "summary": "asks there"}, "actions": []})).unwrap()],
                queues: vec![],
                catalog: Catalog::default(),
                agent_signed_in: None, accounts: None, asked: None,
                bots: None,
                pull_reason: Some("signed out".into()),
            }))
    };
    let mut over_there = there("ses_there1", "Over there", json!({}));
    Arc::make_mut(&mut over_there).agent = Some("codex-cli".into());
    view.lists.insert(PEER, copy(vec![over_there, there("ses_there2", "Also there", json!({"unread": 5, "asked": 20}))]));
    let set = |view: &mut View, list: &LocalList| {
        view.local = Arc::new(Local { list: Some(list.clone()), ..(*view.local).clone() });
    };
    set(&mut view, &list);

    let mut merged = MergedList::default();
    let mut told = BTreeMap::new();
    let cuts = std::cell::Cell::new(0);
    let step = |merged: &mut MergedList, told: &mut BTreeMap<String, Facts>, view: &View| {
        CUTS.set(0);
        let next = merged.next(view, NOW);
        cuts.set(CUTS.get());
        let said = match &next {
            Next::Changed { sessions, gone } => Some((sessions.keys().cloned().collect::<Vec<_>>(), gone.clone())),
            _ => None,
        };
        take(told, merged, next);
        holds(merged, told, view);
        said
    };
    step(&mut merged, &mut told, &view);
    assert_eq!(merged.wholes, 1);

    // A title written again here: that row alone is told, and nothing is made whole again.
    list.sessions.insert("ses_0007".into(), here("chat", "Conversation 7, renamed", json!({})));
    list.seq += 1;
    set(&mut view, &list);
    assert_eq!(step(&mut merged, &mut told, &view), Some((vec!["ses_0007".to_owned()], vec![])));
    assert_eq!(cuts.get(), 0, "neither Chats nor Pinned moved for a title change");
    // (The other computer's parts are in the list: its project, archived row, ask and reason.)
    let line = merged.line().unwrap();
    assert!(line.projects.keys().any(|key| key.contains("peer")), "{:?}", line.projects.keys());
    assert_eq!(line.archived_groups.len(), 3);
    assert_eq!(line.needs_you.len(), 1);
    assert_eq!(line.pull_reasons.as_ref().map(BTreeMap::len), Some(1));
    // Each says the agent it runs on, never its account; one that moves on to another says so.
    let mut moved_on = here("chat", "Conversation 7, renamed", json!({}));
    Arc::make_mut(&mut moved_on).work_provider = Some("claude-code@work".into());
    list.sessions.insert("ses_0007".into(), moved_on);
    list.seq += 1;
    set(&mut view, &list);
    assert_eq!(step(&mut merged, &mut told, &view), Some((vec!["ses_0007".to_owned()], vec![])));
    assert_eq!(["ses_0007", "ses_there1", "ses_0008"].map(|id| told[id].agent.as_deref()), [Some("claude-code"), Some("codex-cli"), None]);
    // One that asks and is unread, and waits on you; a project's row at work.
    list.sessions.insert("ses_0008".into(), here("chat", "Asking", json!({"asked": 9, "unread": 8})));
    list.sessions.insert("ses_app1".into(), here("project", "App 1", json!({"project": "/work/app", "running": true, "updated": 10})));
    list.needs_you = Some(vec![serde_json::from_value(json!({"session": "ses_0008", "asks": {"kind": "question", "summary": "has a question for you"}})).unwrap()]);
    list.projects.insert("/work/app".into(), serde_json::from_value(json!({"name": "App", "asking": 0, "working": 1, "updated": 10, "shown": ["ses_app1"], "total": 4})).unwrap());
    list.seq += 1;
    set(&mut view, &list);
    step(&mut merged, &mut told, &view);
    assert_eq!(merged.line().unwrap().unread_sessions.as_ref().unwrap().len(), 2);
    // Archived, and one put back; one gone, one come.
    list.sessions.insert("ses_0009".into(), here("chat", "Archived now", json!({"archived": true})));
    list.sessions.insert("ses_done".into(), here("chat", "Put away", json!({})));
    list.sessions.remove("ses_0010");
    list.sessions.insert("ses_new".into(), here("chat", "New", json!({})));
    list.seq += 1;
    set(&mut view, &list);
    let (changed, gone) = step(&mut merged, &mut told, &view).unwrap();
    assert_eq!(changed, ["ses_0009", "ses_done", "ses_new"]);
    assert_eq!(gone, ["ses_0010"]);
    // A revision whose rows are the same (a moment elsewhere): only where it's at is told.
    list.seq += 1;
    set(&mut view, &list);
    assert_eq!(step(&mut merged, &mut told, &view), Some((vec![], vec![])));
    // Nothing at all: nothing told.
    assert_eq!(step(&mut merged, &mut told, &view), None);
    assert_eq!(merged.wholes, 1, "this computer's rows alone are applied row by row");
    // The same ID becomes the newest, then pinned, then part of a group chat.
    for more in [
        json!({"updated": 35}),
        json!({"updated": 35, "pinned": true}),
        json!({"updated": 35}),
        json!({"updated": 35, "groupChat": true}),
    ] {
        list.sessions.insert("ses_0012".into(), here("chat", "Conversation 12", more));
        list.seq += 1;
        set(&mut view, &list);
        step(&mut merged, &mut told, &view);
    }
    // The project renamed here: its archived group is named anew, row by row still.
    list.projects.insert("/work/app".into(), serde_json::from_value(json!({"name": "App renamed", "asking": 0, "working": 1, "updated": 10, "shown": ["ses_app1"], "total": 4})).unwrap());
    list.seq += 1;
    set(&mut view, &list);
    step(&mut merged, &mut told, &view);
    assert!(merged.line().unwrap().archived_groups.iter().any(|group| group.title == "App renamed"));
    assert_eq!(merged.wholes, 1);
    // A new epoch (the engine's list read anew): made whole.
    list.epoch = "fixture again".into();
    list.seq = 1;
    set(&mut view, &list);
    step(&mut merged, &mut told, &view);
    assert_eq!(merged.wholes, 2);
    // A conversation held as it moves away (read no longer counted): made whole.
    let mut local = (*view.local).clone();
    local.ownership.frozen.insert("ses_0008".into());
    view.local = Arc::new(local);
    step(&mut merged, &mut told, &view);
    assert_eq!(merged.wholes, 3);
    assert_eq!(merged.line().unwrap().unread_sessions.as_ref().unwrap().len(), 1);

    // One here that the other computer lists too: which shows is the whole list's to say.
    list.sessions.insert("ses_there1".into(), here("chat", "Here too", json!({})));
    list.seq += 1;
    set(&mut view, &list);
    step(&mut merged, &mut told, &view);
    assert_eq!(merged.wholes, 4);
    // The other computer's copy changes: made whole again, told only what changed.
    view.lists.insert(PEER, copy(vec![there("ses_there2", "Also there, renamed", json!({"unread": 5, "asked": 20})), there("ses_there3", "Newly there", json!({}))]));
    let (changed, gone) = step(&mut merged, &mut told, &view).unwrap();
    // (Its row of the one both list stays this computer's.)
    assert_eq!(changed, ["ses_there2", "ses_there3"]);
    assert!(gone.is_empty());
    assert_eq!(merged.wholes, 5);
    // And this computer's rows alone again: row by row.
    list.sessions.insert("ses_0011".into(), here("chat", "Conversation 11, renamed", json!({})));
    list.seq += 1;
    set(&mut view, &list);
    assert_eq!(step(&mut merged, &mut told, &view), Some((vec!["ses_0011".to_owned()], vec![])));
    assert_eq!(merged.wholes, 5);
    // The other computer announcing itself again and again, its agents at work: nothing told,
    // nothing made whole.
    let announce = |view: &mut View, at_work: &str| {
        let mut announced = (*view.announced).clone();
        announced.insert(kuvo_wire::keys::encode(&PEER), serde_json::from_value(json!({
            "at": NOW, "heard": NOW, "list": [{"session": "ses_elsewhere", "kind": "session", "name": at_work}],
        })).unwrap());
        view.announced = Arc::new(announced);
    };
    announce(&mut view, "At work 1");
    step(&mut merged, &mut told, &view);
    // Chats and Pinned follow a pin, a new chat and an archived one, row by row.
    let wholes = merged.wholes;
    list.sessions.insert("ses_0020".into(), here("chat", "Pinned here", json!({"pinned": true})));
    list.sessions.insert("ses_app2".into(), here("project", "App 2", json!({"project": "/work/app", "pinned": true, "updated": 9})));
    list.sessions.insert("ses_newest".into(), here("chat", "", json!({"updated": 40})));
    list.seq += 1;
    set(&mut view, &list);
    step(&mut merged, &mut told, &view);
    let line = merged.line().unwrap();
    assert_eq!(line.chats.as_ref().unwrap().shown[..2], ["ses_0020", "ses_newest"]);
    assert_eq!(line.pinned.as_ref().unwrap().shown, ["ses_app2", "ses_0020"]);
    assert_eq!(line.sessions["ses_newest"].display_title.as_deref(), Some("New Session"));
    assert_eq!(line.sessions["ses_newest"].title.as_deref(), Some(""), "its title stays its own");
    list.sessions.insert("ses_0020".into(), here("chat", "Pinned here", json!({"pinned": true, "archived": true})));
    list.sessions.remove("ses_app2");
    list.seq += 1;
    set(&mut view, &list);
    step(&mut merged, &mut told, &view);
    let line = merged.line().unwrap();
    assert_eq!(line.chats.as_ref().unwrap().shown[0], "ses_newest");
    assert!(line.pinned.as_ref().unwrap().shown.is_empty());
    assert_eq!(merged.wholes, wholes);
    for turn in 2..5 {
        announce(&mut view, &format!("At work {turn}"));
        assert_eq!(step(&mut merged, &mut told, &view), None);
    }
    assert_eq!(merged.wholes, wholes);
}

/// Chats and Pinned of all your computers, each row of one from an earlier Kuvo (which says neither
/// the words to show nor those lists) named here: none, six and seven, and this computer's beside
/// the other's.
#[test]
fn chats_and_pinned_are_cut_across_computers_with_an_older_ones_rows_named() {
    let run = tempfile::tempdir().unwrap();
    let member = Member { id: None, key: PEER, address: None, name: "Other".into(), kind: ComputerKind::Machine };
    let roster = Roster { here: Some([1; 32]), main: Some([1; 32]), name: "Here".into(), members: vec![member] };
    let bridge = BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "fixture".into() }, local_trial: false };
    let (reader, _published) = controlled_reader(run.path().to_owned(), roster, bridge, NOW);
    let mut view = (*reader.view()).clone();
    let mut list = LocalList { epoch: "fixture".into(), seq: 1, needs_you: Some(vec![]), ..LocalList::default() };
    list.projects.insert("/work/garden".into(), serde_json::from_value(json!({"asking": 0, "working": 0})).unwrap());
    let cut = |view: &mut View, list: &LocalList, rows: Vec<Arc<Session>>| {
        view.local = Arc::new(Local { list: Some(list.clone()), ..(*view.local).clone() });
        let value = Lists {
            sessions: rows,
            // (One it has no name for, in a folder of its own system.)
            projects: vec![Project { directory: r"C:\work\billing".into(), facts: serde_json::from_value(json!({"asking": 0, "working": 0})).unwrap() }],
            waiting: vec![], queues: vec![], catalog: Catalog::default(), agent_signed_in: None, accounts: None, asked: None, bots: None, pull_reason: None,
        };
        view.lists.insert(PEER, Arc::new(ListCopy::new(NOW, NOW, value)));
        view.sidebar(NOW).unwrap()
    };
    let more = |count: usize| json!({"cursor": "m5000.0", "count": count});
    let said = |list: &Option<CutList>| serde_json::to_value(list).unwrap();

    // None on either.
    let line = cut(&mut view, &list, vec![]);
    assert_eq!(said(&line.chats), json!({"shown": [], "total": 0}));
    assert_eq!(said(&line.pinned), json!({"shown": [], "total": 0}));
    let name = |line: &SidebarLine, folder: &str| {
        let (_, project) = line.projects.iter().find(|(key, _)| key.ends_with(folder)).unwrap();
        project.display_name.clone().unwrap()
    };
    assert_eq!(name(&line, "/work/garden"), "garden");
    assert_eq!(line.projects["/work/garden"].name, None);
    assert_eq!(name(&line, r"C:\work\billing"), "billing");

    // Three here and three there: six, in one order, nothing more.
    for n in [1, 3, 5] {
        list.sessions.insert(format!("ses_{n}"), here("chat", &format!("Here {n}"), json!({"updated": n * 10})));
    }
    let there = |n: u64, facts: Value| {
        let mut row = (*there(&format!("ses_{n}"), "", json!({"updated": n * 10}))).clone();
        row.facts.title = None;
        for (field, value) in facts.as_object().unwrap() {
            match field.as_str() {
                "pinned" => row.facts.pinned = value.as_bool(),
                "archived" => row.facts.archived = value.as_bool(),
                other => panic!("{other}"),
            }
        }
        Arc::new(row)
    };
    let three = vec![there(2, json!({})), there(4, json!({})), there(6, json!({}))];
    let line = cut(&mut view, &list, three.clone());
    assert_eq!(said(&line.chats), json!({"shown": ["ses_6", "ses_5", "ses_4", "ses_3", "ses_2", "ses_1"], "total": 6, "updated": 60}));
    assert_eq!(line.sessions["ses_6"].display_title.as_deref(), Some("New Session"));
    assert_eq!(line.sessions["ses_6"].title, None, "its title stays its own");
    assert_eq!(line.sessions["ses_5"].display_title.as_deref(), Some("Here 5"));
    let rows = view.sessions(NOW);
    assert!(rows.sessions.iter().all(|row| row.facts.display_title.is_some()));
    assert!(rows.projects.iter().all(|row| row.facts.display_name.is_some()));

    // A seventh there, pinned and the oldest, and an archived one: the pinned first, one more to show.
    let line = cut(&mut view, &list, [three, vec![there(0, json!({"pinned": true})), there(9, json!({"archived": true}))]].concat());
    assert_eq!(said(&line.chats), json!({"shown": ["ses_0", "ses_6", "ses_5", "ses_4", "ses_3", "ses_2"], "total": 7, "updated": 60, "more": more(1)}));
    assert_eq!(said(&line.pinned), json!({"shown": ["ses_0"], "total": 1, "updated": 0}));
    let all = serde_json::to_value(page(&line.sessions, "chats", 5000, 0)).unwrap();
    assert_eq!(all, json!({"project": "chats", "sessions": ["ses_0", "ses_6", "ses_5", "ses_4", "ses_3", "ses_2", "ses_1"], "total": 7, "more": null}));
}

/// A rented computer that stopped while idle is on standby, never away, but only while it said
/// it's rented and its plan is live: a paused one, or one that never said so, is away (#5625).
#[test]
fn a_sandbox_is_on_standby_only_while_it_said_so_and_its_plan_is_live() {
    use crate::directory::Announcement;
    let run = tempfile::tempdir().unwrap();
    let member = Member { id: None, key: PEER, address: None, name: "Sandbox".into(), kind: ComputerKind::Machine };
    let roster = Roster { here: Some([1; 32]), main: Some([1; 32]), name: "Here".into(), members: vec![member] };
    let bridge = BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "fixture".into() }, local_trial: false };
    let (reader, _published) = controlled_reader(run.path().to_owned(), roster, bridge, NOW);
    let mut view = (*reader.view()).clone();
    // Heard from long ago, and since then not answering.
    let then = NOW - 24 * 60 * 60_000;
    view.lists.insert(PEER, Arc::new(ListCopy::new(then, then, Lists {
        sessions: vec![there("ses_sandbox", "On the sandbox", json!({}))],
        projects: vec![], waiting: vec![], queues: vec![], catalog: Catalog::default(),
        agent_signed_in: None, accounts: None, asked: None, bots: None, pull_reason: None,
    })));
    let away = |view: &View| {
        let (_, origin) = view.list_origins(NOW).next().unwrap();
        origin.remote(&[SessionAction::Open]).away
    };
    let said = |view: &mut View, features: Vec<String>| {
        Arc::make_mut(&mut view.announced).insert(kuvo_wire::keys::encode(&PEER), Announcement {
            at: then, heard: Some(then), features: Some(features), ..Announcement::default()
        });
    };

    // It never said it's rented: away like any computer.
    said(&mut view, vec![]);
    assert!(away(&view));
    // It said so, and nobody here holds the account: on standby.
    said(&mut view, vec![crate::manage::RENTAL_GUEST_FEATURE.into()]);
    assert!(!away(&view));
    let plan = |state: &str| crate::setup_lists::RentalPlan::of(&serde_json::from_value(json!({
        "id": "sb_1", "plan": "pro", "billing": "monthly", "state": state, "pendingPlan": null, "pendingBilling": null,
        "overCapacity": false, "subscriptionId": "sub_1", "renews": null, "status": "active",
    })).unwrap());
    // Its plan is live: on standby.
    view.rental_plans = Some(Arc::new([(PEER, plan("ready"))].into()));
    let (_, origin) = view.list_origins(NOW).next().unwrap();
    let actions = [SessionAction::Open, SessionAction::Manage];
    assert_eq!(origin.remote(&actions).actions, actions);
    assert!(origin.remote(&[]).actions.is_empty());
    let from = kuvo_wire::keys::encode(&PEER);
    let menu = view.standby_menu(&from, "ses_sandbox", NOW).unwrap();
    assert!(menu["actions"].as_array().unwrap().iter().any(|a| a["id"] == "rename"));
    assert!(menu["actions"].as_array().unwrap().iter().any(|a| a["id"] == "move"));
    let delete = menu["actions"].as_array().unwrap().last().unwrap();
    assert_eq!(delete["confirm"], json!({"title":"Delete “On the sandbox”?", "label":"Delete", "message":"This can’t be undone."}));
    assert!(view.standby_menu(&from, "ses_another", NOW).is_none());
    assert!(!away(&view));
    // Its plan is paused or ended: away.
    view.rental_plans = Some(Arc::new([(PEER, plan("paused"))].into()));
    assert!(away(&view));
}

/// A session's sub-sessions are its subagents, side chats, and the sessions and reviews it
/// started, wherever they run: those waiting on you first, then at work, then the newest. They're
/// told when they change and only then, and never to another computer.
#[test]
fn a_session_lists_everything_it_started_and_says_so_only_when_that_changes() {
    let run = tempfile::tempdir().unwrap();
    let member = Member { id: None, key: PEER, address: None, name: "Other".into(), kind: ComputerKind::Machine };
    let roster = Roster { here: Some([1; 32]), main: Some([1; 32]), name: "Here".into(), members: vec![member] };
    let bridge = BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "fixture".into() }, local_trial: false };
    let (reader, _published) = controlled_reader(run.path().to_owned(), roster, bridge, NOW);
    let mut view = (*reader.view()).clone();
    let mut list = LocalList { epoch: "fixture".into(), seq: 1, needs_you: Some(vec![]), ..LocalList::default() };
    let put = |list: &mut LocalList, id: &str, kind: &str, more: Value| {
        list.sessions.insert(id.into(), here(kind, id, more));
        list.seq += 1;
    };
    put(&mut list, "ses_lead", "project", json!({"project": "/work/app"}));
    put(&mut list, "ses_talk", "chat", json!({}));
    put(&mut list, "ses_alone", "chat", json!({}));
    put(&mut list, "ses_agent", "subagent", json!({"parent": "ses_lead", "created": 5}));
    put(&mut list, "ses_side", "hidden", json!({"sideOf": "ses_lead", "created": 6}));
    put(&mut list, "ses_started", "project", json!({"project": "/work/app", "line": ["ses_first", "ses_lead"], "created": 7}));
    put(&mut list, "ses_review", "hidden", json!({"reviewPart": true, "line": ["ses_lead"], "created": 8}));
    // Not among them: one archived, one that moved away, a run of Kuvo's own, one a sub-session
    // started, and what a bot started.
    put(&mut list, "ses_old", "subagent", json!({"parent": "ses_lead", "archived": true}));
    put(&mut list, "ses_moved", "chat", json!({"line": ["ses_lead"], "away": true}));
    put(&mut list, "ses_own", "hidden", json!({"line": ["ses_lead"]}));
    put(&mut list, "ses_deeper", "subagent", json!({"parent": "ses_started"}));
    put(&mut list, "ses_bot", "bot", json!({"bot": "bot_mira"}));
    put(&mut list, "ses_bots", "chat", json!({"line": ["ses_bot"]}));
    put(&mut list, "ses_chats", "subagent", json!({"parent": "ses_talk"}));
    // One of them runs on the other computer.
    let copy = |rows: Vec<Arc<Session>>| Arc::new(ListCopy::new(NOW, NOW, Lists {
            sessions: rows, projects: vec![], waiting: vec![], queues: vec![], catalog: Catalog::default(),
            agent_signed_in: None, accounts: None, asked: None, bots: None, pull_reason: None,
        }));
    view.lists.insert(PEER, copy(vec![there("ses_there", "Over there", json!({"line": ["ses_lead"], "created": 9}))]));
    let mut merged = MergedList::default();
    let mut told = BTreeMap::new();
    let mut step = |merged: &mut MergedList, view: &mut View, list: &LocalList| -> Vec<String> {
        view.local = Arc::new(Local { list: Some(list.clone()), ..(*view.local).clone() });
        let next = merged.next(view, NOW);
        let said = if let Next::Changed { sessions, .. } = &next { sessions.keys().cloned().collect() } else { vec![] };
        take(&mut told, merged, next);
        holds(merged, &told, view);
        said
    };
    let subs = |merged: &MergedList, id: &str| merged.line().unwrap().sessions[id].sub_sessions.clone().unwrap_or_default();

    step(&mut merged, &mut view, &list);
    assert_eq!(subs(&merged, "ses_lead"), ["ses_there", "ses_review", "ses_started", "ses_side", "ses_agent"]);
    assert_eq!(subs(&merged, "ses_talk"), ["ses_chats"], "a chat's too");
    assert_eq!(subs(&merged, "ses_started"), ["ses_deeper"]);
    for none in ["ses_alone", "ses_bot", "ses_agent"] {
        assert_eq!(merged.line().unwrap().sessions[none].sub_sessions, None, "{none}");
    }
    // One at work, then another waiting on you: in front, and the lead's row told with theirs.
    put(&mut list, "ses_agent", "subagent", json!({"parent": "ses_lead", "created": 5, "atWork": true}));
    assert_eq!(step(&mut merged, &mut view, &list), ["ses_agent", "ses_lead"]);
    assert_eq!(subs(&merged, "ses_lead")[0], "ses_agent");
    put(&mut list, "ses_side", "hidden", json!({"sideOf": "ses_lead", "created": 6, "asked": 30}));
    assert_eq!(step(&mut merged, &mut view, &list), ["ses_lead", "ses_side"]);
    assert_eq!(subs(&merged, "ses_lead")[..2], ["ses_side", "ses_agent"]);
    // Active again with the order the same: its own row alone.
    put(&mut list, "ses_agent", "subagent", json!({"parent": "ses_lead", "created": 5, "atWork": true, "updated": 50}));
    assert_eq!(step(&mut merged, &mut view, &list), ["ses_agent"]);
    // The lead's own row written again keeps them.
    put(&mut list, "ses_lead", "project", json!({"project": "/work/app", "updated": 60}));
    assert_eq!(step(&mut merged, &mut view, &list), ["ses_lead"]);
    assert_eq!(subs(&merged, "ses_lead").len(), 5);
    // One archived, one deleted: gone from it. The last of a chat's: the field goes too.
    put(&mut list, "ses_started", "project", json!({"project": "/work/app", "line": ["ses_lead"], "created": 7, "archived": true}));
    list.sessions.remove("ses_review");
    list.sessions.remove("ses_chats");
    assert_eq!(step(&mut merged, &mut view, &list), ["ses_lead", "ses_started", "ses_talk"]);
    assert_eq!(subs(&merged, "ses_lead"), ["ses_side", "ses_agent", "ses_there"]);
    assert_eq!(merged.line().unwrap().sessions["ses_talk"].sub_sessions, None);
    assert_eq!(merged.wholes, 1, "all of it row by row");
    // The lead deleted, and back.
    let lead = list.sessions.get("ses_lead").unwrap().clone();
    list.sessions.remove("ses_lead");
    list.seq += 1;
    step(&mut merged, &mut view, &list);
    list.sessions.insert("ses_lead".into(), lead);
    list.seq += 1;
    step(&mut merged, &mut view, &list);
    assert_eq!(subs(&merged, "ses_lead"), ["ses_side", "ses_agent", "ses_there"]);
    // The other computers are told none of it.
    let published = serde_json::to_string(&view.local.publication().unwrap()).unwrap();
    assert!(!published.contains("subSessions"), "{published}");
}

/// What a list of 100 sessions costs with its sub-sessions: nothing between computers, and on this
/// computer's own line only the ids. (`--nocapture` prints the bytes.)
#[test]
fn sub_sessions_cost_the_relay_nothing() {
    let run = tempfile::tempdir().unwrap();
    let roster = Roster { here: Some([1; 32]), main: Some([1; 32]), name: "Here".into(), members: vec![] };
    let bridge = BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "fixture".into() }, local_trial: false };
    let (reader, _published) = controlled_reader(run.path().to_owned(), roster, bridge, NOW);
    let mut view = (*reader.view()).clone();
    let mut list = LocalList { epoch: "fixture".into(), seq: 1, needs_you: Some(vec![]), ..LocalList::default() };
    // 100 sessions, every fourth with three subagents.
    let id = |n: usize| format!("ses_{n:026}");
    for n in 0..100 {
        list.sessions.insert(id(n), here("project", &format!("Review the release changes, part {n}"), json!({"project": "/work/app"})));
        for sub in (0..3).filter(|_| n % 4 == 0) {
            list.sessions.insert(id(1000 + n * 10 + sub), here("subagent", "Check one part of it", json!({"parent": id(n), "created": sub})));
        }
    }
    view.local = Arc::new(Local { list: Some(list), ..(*view.local).clone() });
    let mut line = view.sidebar(NOW).unwrap();
    let size = |line: &SidebarLine| serde_json::to_vec(line).unwrap().len();
    let with = size(&line);
    for facts in line.sessions.values_mut() {
        facts.sub_sessions = None;
    }
    let without = size(&line);
    let relay = serde_json::to_vec(&view.local.publication().unwrap()).unwrap();
    println!("this computer's line: {without} bytes before, {with} after; to another computer: {} before and after", relay.len());
    assert!(!String::from_utf8(relay).unwrap().contains("subSessions"));
    // (An id and its quotes and comma for each of 75, and the field's name for each of 25.)
    assert!(with - without <= 75 * 33 + 25 * 20, "{}", with - without);
}

/// For an app that draws what a session started under it (`started=under`), that row is only there:
/// out of its project's list and Chats, their totals and pages. One keeps its own row while it's
/// pinned, or when its starter is a bot, archived, in another list or itself under another. Any
/// other app's lists are as they were.
#[test]
fn a_started_session_is_only_under_its_starter_for_an_app_that_draws_it_there() {
    let run = tempfile::tempdir().unwrap();
    let roster = Roster { here: Some([1; 32]), main: Some([1; 32]), name: "Here".into(), members: vec![] };
    let bridge = BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "fixture".into() }, local_trial: false };
    let (reader, _published) = controlled_reader(run.path().to_owned(), roster, bridge, NOW);
    let mut view = (*reader.view()).clone();
    let mut list = LocalList { epoch: "fixture".into(), seq: 1, needs_you: Some(vec![]), ..LocalList::default() };
    let put = |list: &mut LocalList, id: &str, kind: &str, updated: u64, more: Value| {
        let mut facts = json!({"updated": updated});
        if kind == "project" {
            facts["project"] = json!("/work/app");
        }
        facts.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        list.sessions.insert(id.into(), here(kind, id, facts));
        // (Its project as this computer's own list says it: every row beside the others.)
        let rows: BTreeMap<_, _> = list.sessions.iter().map(|(id, row)| (id.clone(), row.facts.clone())).collect();
        for key in ["/work/app", "/work/site"] {
            let first = serde_json::to_value(page(&rows, key, 6, 0)).unwrap();
            let mut facts = json!({"asking": 0, "working": 0, "shown": first["sessions"], "total": first["total"]});
            if !first["more"].is_null() {
                facts["more"] = first["more"].clone();
            }
            list.projects.insert(key.into(), serde_json::from_value(facts).unwrap());
        }
        list.seq += 1;
    };
    put(&mut list, "ses_lead", "project", 10, json!({}));
    for n in 0..8 {
        put(&mut list, &format!("ses_other{n}"), "project", 20 + n, json!({}));
    }
    put(&mut list, "ses_part", "project", 90, json!({"line": ["ses_lead"]}));
    // What keeps its own row.
    put(&mut list, "ses_deeper", "project", 80, json!({"line": ["ses_lead", "ses_part"]}));
    put(&mut list, "ses_bot", "bot", 1, json!({"bot": "bot_mira"}));
    put(&mut list, "ses_bots", "project", 70, json!({"line": ["ses_bot"]}));
    put(&mut list, "ses_site", "project", 60, json!({"project": "/work/site", "line": ["ses_lead"]}));
    put(&mut list, "ses_old", "project", 1, json!({"archived": true}));
    put(&mut list, "ses_olds", "project", 50, json!({"line": ["ses_old"]}));
    // Two that say they started each other: neither goes missing.
    put(&mut list, "ses_round1", "project", 41, json!({"line": ["ses_round2"]}));
    put(&mut list, "ses_round2", "project", 40, json!({"line": ["ses_round1"]}));
    put(&mut list, "ses_talk", "chat", 5, json!({}));
    put(&mut list, "ses_talks", "chat", 6, json!({"line": ["ses_talk"]}));

    let (mut merged, mut told) = (MergedList::new(Beside::Under), BTreeMap::new());
    let mut step = |merged: &mut MergedList, view: &mut View, list: &LocalList| {
        view.local = Arc::new(Local { list: Some(list.clone()), ..(*view.local).clone() });
        let next = merged.next(view, NOW);
        take(&mut told, merged, next);
        // (Row by row or made whole, the same; its rows are every follower's.)
        let mut whole = MergedList::new(Beside::Under);
        whole.next(view, NOW);
        assert_eq!(merged.line(), whole.line());
        assert_eq!(told, view.sidebar(NOW).unwrap().sessions);
    };
    let app = |line: &SidebarLine| serde_json::to_value(&line.projects["/work/app"]).unwrap();

    step(&mut merged, &mut view, &list);
    let line = merged.line().unwrap();
    let listed = app(line);
    assert_eq!(listed["shown"], json!(["ses_deeper", "ses_bots", "ses_olds", "ses_round1", "ses_round2", "ses_other7"]));
    assert_eq!((&listed["total"], &listed["more"]), (&json!(14), &json!({"cursor": "u14.1", "count": 8})));
    assert_eq!(line.projects["/work/site"].shown.as_ref().unwrap(), &["ses_site"]);
    assert_eq!(line.chats.as_ref().unwrap().shown, ["ses_talk"]);
    let subs = line.sessions["ses_lead"].sub_sessions.as_ref().unwrap();
    assert!(subs.contains(&"ses_part".to_owned()) && subs.contains(&"ses_site".to_owned()), "each under its starter all the same");
    // Its next page, by its own cursor.
    let next = serde_json::to_value(page_listed(&view, NOW, "/work/app", 14, 1, Beside::Under).unwrap()).unwrap();
    assert_eq!((next["sessions"].as_array().unwrap().len(), &next["total"], &next["more"]), (14, &json!(14), &Value::Null));
    assert!(!next["sessions"].as_array().unwrap().contains(&json!("ses_part")));
    // Another app's list: beside each other, by its own cursor.
    let before = view.sidebar(NOW).unwrap();
    assert_eq!((&app(&before)["shown"][0], &app(&before)["total"]), (&json!("ses_part"), &json!(15)));
    assert_eq!(app(&before)["more"]["cursor"], "s15.1");
    assert_eq!(before.chats.unwrap().shown, ["ses_talks", "ses_talk"]);

    // At work, it brings the session over it up; pinned, it has its own row, and Pinned has it.
    put(&mut list, "ses_part", "project", 90, json!({"line": ["ses_lead"], "atWork": true}));
    step(&mut merged, &mut view, &list);
    assert_eq!(app(merged.line().unwrap())["shown"][0], "ses_lead");
    put(&mut list, "ses_part", "project", 90, json!({"line": ["ses_lead"], "pinned": true}));
    step(&mut merged, &mut view, &list);
    let line = merged.line().unwrap();
    assert_eq!(app(line)["shown"][0], "ses_part");
    // (And what it started is under it now that it has a row.)
    assert!(!app(line)["shown"].as_array().unwrap().contains(&json!("ses_deeper")));
    assert_eq!(line.pinned.as_ref().unwrap().shown, ["ses_part"]);
    // The starter archived, then a chat's deleted: each has its own row again.
    put(&mut list, "ses_part", "project", 90, json!({"line": ["ses_lead"]}));
    put(&mut list, "ses_lead", "project", 10, json!({"archived": true}));
    list.sessions.remove("ses_talk");
    step(&mut merged, &mut view, &list);
    let line = merged.line().unwrap();
    assert_eq!(app(line)["shown"][0], "ses_part");
    assert_eq!(line.chats.as_ref().unwrap().shown, ["ses_talks"]);
    assert_eq!(merged.wholes, 1, "all of it row by row");
}

/// For an app that keeps the sessions bots started apart (`bots=apart`): yours alone are in the
/// projects' lists and Chats, however many a bot starts on either computer, and those are counted
/// whole and paged by themselves. One you pinned stays with yours, one that asks still waits on you,
/// and a bot at work moves no project.
#[test]
fn sessions_bots_started_are_counted_and_paged_apart_from_yours() {
    let run = tempfile::tempdir().unwrap();
    let member = Member { id: None, key: PEER, address: None, name: "Other".into(), kind: ComputerKind::Machine };
    let roster = Roster { here: Some([1; 32]), main: Some([1; 32]), name: "Here".into(), members: vec![member] };
    let bridge = BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "fixture".into() }, local_trial: false };
    let (reader, _published) = controlled_reader(run.path().to_owned(), roster, bridge, NOW);
    let mut view = (*reader.view()).clone();
    let mut list = LocalList { epoch: "fixture".into(), seq: 1, needs_you: Some(vec![]), ..LocalList::default() };
    let put = |list: &mut LocalList, id: &str, kind: &str, updated: u64, more: Value| {
        let mut facts = json!({"updated": updated});
        if kind == "project" {
            facts["project"] = json!("/work/app");
        }
        facts.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        list.sessions.insert(id.into(), here(kind, id, facts));
        list.seq += 1;
    };
    let mira = |more: Value| {
        let mut facts = json!({"bot": "bot_mira", "line": ["ses_mira"]});
        facts.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        facts
    };
    for (key, updated) in [("/work/app", 900), ("/work/site", 50)] {
        list.projects.insert(key.into(), serde_json::from_value(json!({"asking": 0, "working": 0, "shown": [], "total": 0, "updated": updated})).unwrap());
    }
    put(&mut list, "ses_mira", "bot", 1, json!({"bot": "bot_mira"}));
    put(&mut list, "ses_own", "project", 10, json!({"unread": 2}));
    put(&mut list, "ses_site", "project", 50, json!({"project": "/work/site"}));
    for n in 0..130 {
        put(&mut list, &format!("ses_job{n:03}"), "project", 100 + n, mira(json!({})));
    }
    put(&mut list, "ses_kept", "project", 5, mira(json!({"pinned": true})));
    put(&mut list, "ses_old", "project", 6, mira(json!({"archived": true})));
    put(&mut list, "ses_asks", "project", 7, mira(json!({"asked": 20})));
    put(&mut list, "ses_works", "project", 8, mira(json!({"atWork": true, "unread": 4})));
    // What that one started in its turn is the bot's too, and so is one the bot never asked to hear
    // of: neither says which bot, only who started it.
    put(&mut list, "ses_part", "project", 9, json!({"line": ["ses_mira", "ses_works"]}));
    put(&mut list, "ses_quiet", "project", 3, json!({"project": "/work/site", "line": ["ses_mira"]}));
    put(&mut list, "ses_talk", "chat", 5, json!({}));
    put(&mut list, "ses_botchat", "chat", 6, mira(json!({})));
    list.needs_you = Some(vec![NeedsYou { session: "ses_asks".into(), asks: default_ask() }]);
    let mut rows = vec![
        there("ses_there1", "Mine there", json!({"kind": "project", "directory": "/work/peer", "project": "/work/peer", "updated": 30})),
        there("ses_there2", "A bot's there", json!({"kind": "project", "directory": "/work/peer", "project": "/work/peer", "updated": 40, "bot": "bot_there"})),
    ];
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    view.lists.insert(PEER, Arc::new(ListCopy::new(NOW, NOW, Lists {
        sessions: rows,
        projects: vec![Project { directory: "/work/peer".into(), facts: project("Peer", 2) }],
        waiting: vec![], queues: vec![], catalog: Catalog::default(), agent_signed_in: None, accounts: None, asked: None, bots: None, pull_reason: None,
    })));

    let mut merged = MergedList::new(Beside::BotsApart);
    let step = |merged: &mut MergedList, view: &mut View, list: &LocalList| {
        view.local = Arc::new(Local { list: Some(list.clone()), ..(*view.local).clone() });
        merged.next(view, NOW);
        let mut whole = MergedList::new(Beside::BotsApart);
        whole.next(view, NOW);
        assert_eq!(merged.line(), whole.line(), "row by row as made whole");
    };
    let said = |line: &SidebarLine, key: &str| {
        let (_, facts) = line.projects.iter().find(|(name, _)| name.ends_with(key)).unwrap();
        serde_json::to_value(facts).unwrap()
    };

    step(&mut merged, &mut view, &list);
    let line = merged.line().unwrap();
    let app = said(line, "/work/app");
    assert_eq!(app["shown"], json!(["ses_kept", "ses_own"]));
    assert_eq!((&app["total"], app.get("more")), (&json!(2), None));
    assert_eq!(app["byBots"], json!({"total": 133, "working": 1, "unread": 1}));
    assert_eq!(said(line, "/work/peer")["shown"], json!(["ses_there1"]));
    assert_eq!(said(line, "/work/peer")["byBots"], json!({"total": 1, "working": 0, "unread": 0}));
    assert_eq!(said(line, "/work/site")["byBots"], json!({"total": 1, "working": 0, "unread": 0}));
    assert_eq!(said(line, "/work/site")["shown"], json!(["ses_site"]));
    let chats = serde_json::to_value(&line.chats).unwrap();
    assert_eq!((&chats["shown"], &chats["total"]), (&json!(["ses_talk"]), &json!(1)));
    assert_eq!(chats["byBots"], json!({"total": 1, "working": 0, "unread": 0}));
    assert_eq!(line.needs_you[0].session, "ses_asks");
    // (An unread one says it's a bot's; one of yours doesn't.)
    let unread: Vec<_> = line.unread_sessions.iter().flatten().map(|target| (target.root.as_str(), target.by_bot)).collect();
    assert_eq!(unread, [("ses_works", Some(true)), ("ses_own", None)]);
    assert!(line.sessions.contains_key("ses_job000"), "its row is there to open");
    // (Your own newest is in the other project, however late a bot worked in this one.)
    assert_eq!(line.project_order.as_ref().unwrap(), &["/work/site", "/work/app"]);
    put(&mut list, "ses_job000", "project", 5000, mira(json!({"atWork": true})));
    step(&mut merged, &mut view, &list);
    let line = merged.line().unwrap();
    assert_eq!(line.project_order.as_ref().unwrap(), &["/work/site", "/work/app"]);
    assert_eq!(said(line, "/work/app")["byBots"]["working"], 2);
    // One you pin is yours, one archived is in neither, one gone isn't counted; and one is a bot's from
    // the moment its row says so.
    let total = |merged: &MergedList| said(merged.line().unwrap(), "/work/app")["byBots"]["total"].clone();
    put(&mut list, "ses_fresh", "project", 6000, json!({}));
    step(&mut merged, &mut view, &list);
    assert_eq!((total(&merged), said(merged.line().unwrap(), "/work/app")["shown"].clone()), (json!(133), json!(["ses_kept", "ses_fresh", "ses_own"])));
    put(&mut list, "ses_fresh", "project", 6000, json!({"line": ["ses_mira"]}));
    step(&mut merged, &mut view, &list);
    assert_eq!((total(&merged), said(merged.line().unwrap(), "/work/app")["shown"].clone()), (json!(134), json!(["ses_kept", "ses_own"])));
    put(&mut list, "ses_fresh", "project", 6000, json!({"line": ["ses_mira"], "pinned": true}));
    step(&mut merged, &mut view, &list);
    assert_eq!((total(&merged), said(merged.line().unwrap(), "/work/app")["shown"].clone()), (json!(133), json!(["ses_fresh", "ses_kept", "ses_own"])));
    put(&mut list, "ses_fresh", "project", 6000, json!({"line": ["ses_mira"], "archived": true}));
    step(&mut merged, &mut view, &list);
    assert_eq!((total(&merged), said(merged.line().unwrap(), "/work/app")["shown"].clone()), (json!(133), json!(["ses_kept", "ses_own"])));
    list.sessions.remove("ses_fresh");
    list.seq += 1;
    step(&mut merged, &mut view, &list);
    assert_eq!(total(&merged), json!(133));
    assert_eq!(merged.wholes, 1, "row by row");

    // Their own pages: those that ask, those at work, then the newest, to the last one.
    let page = |project: &str, shown: usize, step: u32| {
        serde_json::to_value(page_listed(&view, NOW, project, shown, step, Beside::ByBots).unwrap()).unwrap()
    };
    let first = page("/work/app", 50, 3);
    assert_eq!(&first["sessions"].as_array().unwrap()[..4], &json!(["ses_asks", "ses_job000", "ses_works", "ses_job129"]).as_array().unwrap()[..]);
    assert_eq!((&first["total"], &first["more"]), (&json!(133), &json!({"cursor": "o130.4", "count": 80})));
    let all = page("/work/app", 5000, 9);
    assert_eq!((all["sessions"].as_array().unwrap().len(), &all["more"]), (133, &Value::Null));
    assert_eq!(page("chats", 50, 3)["sessions"], json!(["ses_botchat"]));
    // An earlier app's list has them all beside each other, as it always did.
    // (The one a bot's session started is under that one there.)
    for (listed, total) in [(Beside::All, 135), (Beside::Under, 134)] {
        assert_eq!(serde_json::to_value(page_listed(&view, NOW, "/work/app", 5000, 9, listed).unwrap()).unwrap()["total"], total);
    }
}

/// Sessions made to take part in a group chat, on either computer: they're opened there, so they're
/// in no list of yours, count nowhere, mark nothing and don't wait on you beside it. Their rows are
/// there to open and to find, and one you pin is in Pinned. What one of them started has no row
/// over it, so it keeps its own.
#[test]
fn sessions_made_for_a_group_chat_are_in_no_list_of_yours() {
    let run = tempfile::tempdir().unwrap();
    let member = Member { id: None, key: PEER, address: None, name: "Other".into(), kind: ComputerKind::Machine };
    let roster = Roster { here: Some([1; 32]), main: Some([1; 32]), name: "Here".into(), members: vec![member] };
    let bridge = BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "fixture".into() }, local_trial: false };
    let (reader, _published) = controlled_reader(run.path().to_owned(), roster, bridge, NOW);
    let mut view = (*reader.view()).clone();
    let mut list = LocalList { epoch: "fixture".into(), seq: 1, needs_you: Some(vec![]), ..LocalList::default() };
    let put = |list: &mut LocalList, id: &str, kind: &str, updated: u64, more: Value| {
        let mut facts = json!({"updated": updated});
        if kind == "project" {
            facts["project"] = json!("/work/app");
        }
        facts.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        list.sessions.insert(id.into(), here(kind, id, facts));
        let rows: BTreeMap<_, _> = list.sessions.iter().map(|(id, row)| (id.clone(), row.facts.clone())).collect();
        let first = serde_json::to_value(page(&rows, "/work/app", 6, 0)).unwrap();
        list.projects.insert("/work/app".into(), serde_json::from_value(json!({"asking": 0, "working": 0, "shown": first["sessions"], "total": first["total"]})).unwrap());
        list.seq += 1;
    };
    let made = |more: Value| {
        let mut facts = json!({"groupChat": true});
        facts.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        facts
    };
    put(&mut list, "ses_mira", "bot", 1, json!({"bot": "bot_mira"}));
    put(&mut list, "ses_own", "project", 10, json!({"unread": 2}));
    put(&mut list, "ses_neon", "project", 90, made(json!({"asked": 20, "unread": 21})));
    // (The one a bot brought is that bot's work too, and isn't counted with it.)
    put(&mut list, "ses_brought", "project", 89, made(json!({"bot": "bot_mira"})));
    put(&mut list, "ses_astra", "chat", 91, made(json!({"atWork": true})));
    put(&mut list, "ses_part", "project", 9, json!({"line": ["ses_neon"]}));
    put(&mut list, "ses_talk", "chat", 5, json!({}));
    list.needs_you = Some(vec![serde_json::from_value(json!({"session": "ses_neon", "asks": {"kind": "question", "summary": "asks here"}})).unwrap()]);
    let peer = |more: Value| {
        let mut facts = json!({"kind": "project", "directory": "/work/peer", "project": "/work/peer", "updated": 30});
        facts.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        facts
    };
    view.lists.insert(PEER, Arc::new(ListCopy::new(NOW, NOW, Lists {
        sessions: vec![there("ses_there1", "Mine there", peer(json!({}))), there("ses_there2", "Neon there", peer(made(json!({"asked": 5, "unread": 6}))))],
        projects: vec![Project { directory: "/work/peer".into(), facts: project("Peer", 2) }],
        waiting: vec![serde_json::from_value(json!({"session": "ses_there2", "since": 20, "asks": {"kind": "question", "summary": "asks there"}, "actions": []})).unwrap()],
        queues: vec![], catalog: Catalog::default(), agent_signed_in: None, accounts: None, asked: None, bots: None, pull_reason: None,
    })));

    view.local = Arc::new(Local { list: Some(list.clone()), ..(*view.local).clone() });
    let asks = |peer, ids: [&str; 2]| ids.map(|id| view.asks_in_group_chat(peer, id));
    assert_eq!((asks(None, ["ses_neon", "ses_own"]), asks(Some(&PEER), ["ses_there2", "ses_there1"])), ([true, false], [true, false]), "its group chat says so");
    for beside in [Beside::All, Beside::Under, Beside::BotsApart] {
        let mut merged = MergedList::new(beside);
        let mut now = list.clone();
        view.local = Arc::new(Local { list: Some(now.clone()), ..(*view.local).clone() });
        merged.next(&view, NOW);
        let shown = |merged: &MergedList| {
            let line = merged.line().unwrap();
            let listed = |key: &str| line.projects.iter().find(|(name, _)| name.ends_with(key)).map(|(_, facts)| serde_json::to_value(facts).unwrap()).unwrap();
            let (app, peer) = (listed("/work/app"), listed("/work/peer"));
            assert!(app.get("byBots").is_none() && peer.get("byBots").is_none(), "{beside:?}");
            let unread: Vec<_> = line.unread_sessions.iter().flatten().map(|target| target.root.clone()).collect();
            assert_eq!((unread, line.needs_you.len()), (vec!["ses_own".to_owned()], 0), "{beside:?}");
            assert!(["ses_neon", "ses_brought", "ses_astra", "ses_there2"].iter().all(|id| line.sessions.contains_key(*id)), "to open and to find");
            json!([app["shown"], app["total"], peer["shown"], peer["total"], line.chats.as_ref().unwrap().shown, line.pinned.as_ref().unwrap().shown])
        };
        assert_eq!(shown(&merged), json!([["ses_own", "ses_part"], 2, ["ses_there1"], 1, ["ses_talk"], []]), "{beside:?}");
        // The same row by row, and one you pin is in Pinned alone.
        put(&mut now, "ses_astra", "chat", 92, made(json!({"pinned": true})));
        view.local = Arc::new(Local { list: Some(now), ..(*view.local).clone() });
        merged.next(&view, NOW);
        assert_eq!(shown(&merged), json!([["ses_own", "ses_part"], 2, ["ses_there1"], 1, ["ses_talk"], ["ses_astra"]]), "{beside:?}");
        assert_eq!(merged.wholes, 1);
    }
}

/// A project's ID is told with its row, and one from a computer that doesn't say it has none.
#[test]
fn a_peers_project_says_its_id_only_where_its_computer_does() {
    let run = tempfile::tempdir().unwrap();
    let member = Member { id: None, key: PEER, address: None, name: "Other".into(), kind: ComputerKind::Machine };
    let roster = Roster { here: Some([1; 32]), main: Some([1; 32]), name: "Here".into(), members: vec![member] };
    let bridge = BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "fixture".into() }, local_trial: false };
    let (reader, _published) = controlled_reader(run.path().to_owned(), roster, bridge, NOW);
    let mut view = (*reader.view()).clone();
    let before = json!({"directory": "/work/before", "facts": {"name": "Before", "asking": 0, "working": 0, "shown": [], "total": 0}});
    let mut newer = before.clone();
    newer["directory"] = json!("/work/newer");
    newer["facts"]["id"] = json!("project_0123456789abcdef");
    let read = |row: &serde_json::Value| serde_json::from_value::<Project>(row.clone()).unwrap();
    // What it adds to a row, each time that row is sent.
    let size = |row: &serde_json::Value| serde_json::to_string(&read(row)).unwrap().len();
    let mut without = newer.clone();
    without["facts"].as_object_mut().unwrap().remove("id");
    assert_eq!(size(&newer) - size(&without), 32);

    view.local = Arc::new(Local { list: Some(LocalList { epoch: "fixture".into(), seq: 1, needs_you: Some(vec![]), ..LocalList::default() }), ..(*view.local).clone() });
    view.lists.insert(PEER, Arc::new(ListCopy::new(NOW, NOW, Lists {
        sessions: vec![], projects: vec![read(&before), read(&newer)], waiting: vec![], queues: vec![], catalog: Catalog::default(),
        agent_signed_in: None, accounts: None, asked: None, bots: None, pull_reason: None,
    })));
    let line = view.sidebar(NOW).unwrap();
    let id = |folder: &str| line.projects.iter().find(|(key, _)| key.ends_with(folder)).unwrap().1.id.clone();
    assert_eq!((id("/work/before"), id("/work/newer")), (None, Some("project_0123456789abcdef".into())));
}

/// A fresh follower computes the reference after every change, including
/// structural changes interleaved with edits that can take the short path.
#[test]
fn five_computers_agree_with_a_fresh_sidebar_after_each_edit() {
    for observer in 0..5 {
        check_sidebar_edits(observer);
    }
}

/// Count every ordinary session once, even beyond the first six. Pinned
/// is a shortcut. Use the ungrouped list so bot and child rows count too.
fn check_membership(line: &SidebarLine, observer: usize, step: usize) {
    let mut ids = Vec::new();
    let chats = line.chats.as_ref().unwrap();
    let pages = line.projects.iter().map(|(key, page)| {
        (key.as_str(), page.shown.as_deref().unwrap(), page.total.as_ref().unwrap())
    }).chain([("chats", chats.shown.as_slice(), &chats.total)]);
    for (key, shown, total) in pages {
        let all = page(&line.sessions, key, 5000, 0);
        assert_eq!(total, &all.total, "computer {observer}, step {step}, {key}");
        assert_eq!(shown, &all.sessions[..all.sessions.len().min(FIRST_SHOWN)], "computer {observer}, step {step}, {key}");
        ids.extend_from_slice(shown);
        ids.extend_from_slice(&all.sessions[shown.len()..]);
    }
    ids.sort();
    let expected: Vec<_> = line.sessions.iter().filter(|(_, row)| in_projects(row) || in_chats(row))
        .map(|(id, _)| id.clone()).collect();
    assert_eq!(ids, expected, "computer {observer}, step {step}");
}

fn check_sidebar_edits(observer: usize) {
    use kuvo_wire::keys::encode;
    let run = tempfile::tempdir().unwrap();
    let here_key = [observer as u8 + 1; 32];
    let members = (1..=5).filter(|n| *n != here_key[0]).map(|n| Member {
        id: None, key: [n; 32], address: Some([n; 16]), name: format!("Lab {n}"), kind: ComputerKind::Machine,
    }).collect();
    let roster = Roster { here: Some(here_key), main: Some([1; 32]), name: "Here".into(), members };
    let bridge = BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "fixture".into() }, local_trial: false };
    let (reader, _published) = controlled_reader(run.path().to_owned(), roster, bridge, NOW);
    let mut view = (*reader.view()).clone();
    view.queue_waiting = Some(Arc::new(QueueWaiting::default()));
    let mut local = LocalList { epoch: "here".into(), seq: 1, needs_you: Some(vec![]), ..Default::default() };
    // Three computers added the same path independently. The other two
    // only host visits and must never acquire a project of their own.
    let directory = "/work/app";
    let added = [0, 2, 4];
    let project_names = |present: &[bool; 5]| added.into_iter()
        .filter(|&i| i == observer || present[i])
        .map(|i| {
            let key = if i == observer { directory.to_owned() }
                else { format!("{}:{directory}", encode(&[i as u8 + 1; 32])) };
            (key, format!("App {i}"))
        }).collect::<BTreeMap<_, _>>();
    let names = |line: &SidebarLine| line.projects.iter()
        .map(|(key, page)| (key.clone(), page.name.clone().unwrap_or_default()))
        .collect::<BTreeMap<_, _>>();
    let all_projects = project_names(&[true; 5]);
    if added.contains(&observer) {
        local.projects.insert(directory.into(), project(&format!("App {observer}"), 0));
    }
    let mut peers = [0, 1, 2, 3, 4].map(|i| Arc::new(ListCopy::new(NOW, NOW, Lists {
        sessions: vec![], projects: if added.contains(&i) {
            vec![Project { directory: directory.into(), facts: project(&format!("App {i}"), 0) }]
        } else { vec![] },
        waiting: vec![], queues: vec![], catalog: Catalog::default(),
        agent_signed_in: None, accounts: None, asked: None, bots: None, pull_reason: None,
    })));
    let mut present = [true; 5];
    let mut complete = MergedList::default();
    let mut followers = [Beside::All, Beside::BotsApart, Beside::Under]
        .map(|listed| (MergedList::new(listed), BTreeMap::new()));
    // A reproducible order, including ties in the ranking and several
    // changes in a row to the same session.
    let mut seed = 31_u64;
    let mut pick = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as usize % n
    };
    let mut rows = BTreeMap::<String, (usize, Value)>::new();
    for step in 0..3200 {
        let n = pick(48);
        let id = format!("ses_{n:02}");
        let action = pick(16);
        if action == 0 {
            let i = pick(peers.len());
            present[i] = !present[i];
        } else {
            let before = rows.remove(&id);
            let old = before.as_ref().map(|(owner, _)| *owner);
            let (mut owner, mut row) = before.unwrap_or_else(|| {
                let mut row = json!({"title":id});
                if n % 3 == 0 {
                    row["kind"] = json!("project");
                    row["project"] = json!(directory);
                    (added[pick(added.len())], row)
                } else {
                    (pick(5), row)
                }
            });
            let toggle = |row: &mut Value, name: &str, value: Value| {
                if row.as_object_mut().unwrap().remove(name).is_none() { row[name] = value; }
            };
            match action {
                2 => {
                    if row["kind"] == "project" && row.get("home").is_none() {
                        let key = encode(&[owner as u8 + 1; 32]);
                        row["home"] = json!({"computer":key,"name":"Home","trip":"trip_1"});
                    }
                    owner = (owner + 1 + pick(4)) % 5;
                    if row["home"]["computer"] == encode(&[owner as u8 + 1; 32]) {
                        row.as_object_mut().unwrap().remove("home");
                    }
                }
                3 => toggle(&mut row, "archived", json!(true)),
                4 => toggle(&mut row, "pinned", json!(true)),
                5 => toggle(&mut row, "bot", json!("bot_check")),
                6 if n > 0 => toggle(&mut row, "line", json!([format!("ses_{:02}", pick(n))])),
                7 => toggle(&mut row, "asked", json!(step + 1)),
                8 => toggle(&mut row, "unread", json!(step + 1)),
                9 => toggle(&mut row, "running", json!(true)),
                10 => row["title"] = json!(format!("New {step}")),
                _ => row["updated"] = json!(1 + pick(30)),
            }
            let remove = action == 1 && old.is_some();
            for i in 0..5 {
                if old != Some(i) && i != owner { continue; }
                let keep = !remove && i == owner;
                if i == observer {
                    local.seq += 1;
                    if keep {
                        local.sessions.insert(id.clone(), here("chat", &id, row.clone()));
                    } else {
                        local.sessions.remove(&id);
                    }
                } else {
                    let copy = Arc::make_mut(&mut peers[i]);
                    copy.at += 1;
                    let list = &mut copy.value.sessions;
                    match list.binary_search_by(|session| session.id.cmp(&id)) {
                        Ok(at) if keep => list[at] = there(&id, &id, row.clone()),
                        Ok(at) => { list.remove(at); }
                        Err(at) if keep => list.insert(at, there(&id, &id, row.clone())),
                        Err(_) => {}
                    }
                }
            }
            if !remove { rows.insert(id, (owner, row)); }
        }
        if let Some(page) = local.projects.get_mut(directory) {
            let members = local.sessions.iter().filter(|(_, row)| in_projects(&row.facts) && row.facts.home.is_none())
                .map(|(id, row)| (id, &row.facts)).collect();
            set_project_page(directory, page, members);
        }
        view.local = Arc::new(Local { list: Some(local.clone()), ..(*view.local).clone() });
        for (i, peer) in peers.iter().enumerate() {
            if i != observer { view.lists.insert([1 + i as u8; 32], peer.clone()); }
        }
        complete.next(&view, NOW);
        assert_eq!(names(complete.line().unwrap()), all_projects, "computer {observer}, step {step}");
        check_membership(complete.line().unwrap(), observer, step);
        // Also compare all three variants with copies missing and returning.
        for (i, available) in present.iter().enumerate() {
            if !available { view.lists.remove(&[1 + i as u8; 32]); }
        }
        let expected = project_names(&present);
        for (followed, told) in &mut followers {
            let next = followed.next(&view, NOW);
            assert_eq!(names(followed.line().unwrap()), expected, "computer {observer}, step {step}");
            take(told, followed, next);
            let mut fresh = MergedList::new(followed.listed);
            fresh.next(&view, NOW);
            assert_eq!(followed.line(), fresh.line(), "sidebar at step {step}");
            assert_eq!(told, &fresh.line().unwrap().sessions, "delivered rows at step {step}");
            assert_eq!(followed.waiting_counts(&view, NOW), fresh.waiting_counts(&view, NOW), "waiting at step {step}");
        }
    }
}

#[test]
fn a_local_project_counts_its_session_working_elsewhere() {
    let run = tempfile::tempdir().unwrap();
    let member = Member { id: None, key: PEER, address: None, name: "B".into(), kind: ComputerKind::Machine };
    let roster = Roster { here: Some([1; 32]), main: Some([1; 32]), name: "A".into(), members: vec![member] };
    let home = roster.local().id;
    let bridge = BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "fixture".into() }, local_trial: false };
    let (reader, _published) = controlled_reader(run.path().to_owned(), roster, bridge, NOW);
    let mut view = (*reader.view()).clone();
    let key = "/work/app";
    let mut local = LocalList { epoch: "A".into(), seq: 1, needs_you: Some(vec![]), ..Default::default() };
    let mut page = project("App", 1);
    page.shown = Some(vec!["ses_here".into()]);
    local.projects.insert(key.into(), page);
    local.sessions.insert("ses_here".into(), here("project", "Here", json!({"project":key})));
    view.local = Arc::new(Local { list: Some(local), ..(*view.local).clone() });
    let away = there("ses_away", "Away", json!({
        "kind":"project", "project":key, "updated":10, "atWork":true,
        "home":{"computer":home,"name":"A","trip":"trip_1"}
    }));
    view.lists.insert(PEER, Arc::new(ListCopy::new(NOW, NOW, Lists {
        sessions: vec![away], projects: vec![], waiting: vec![], queues: vec![], catalog: Catalog::default(),
        agent_signed_in: None, accounts: None, asked: None, bots: None, pull_reason: None,
    })));
    let mut sidebar = MergedList::default();
    sidebar.next(&view, NOW);
    let page = &sidebar.line().unwrap().projects[key];
    assert_eq!(page.total, Some(2.into()));
    assert_eq!(page.working, Number::from(1));
    assert_eq!(page.updated, Some(10.into()));
    assert!(page.on.is_none());
    assert_eq!(page.shown.as_ref().unwrap(), &["ses_away", "ses_here"]);
    let change = Arc::make_mut(view.lists.get_mut(&PEER).unwrap());
    change.at += 1;
    Arc::make_mut(&mut change.value.sessions[0]).facts.asked = Some(11.into());
    sidebar.next(&view, NOW);
    let page = &sidebar.line().unwrap().projects[key];
    assert_eq!((&page.asking, &page.working), (&1.into(), &0.into()));
    assert_eq!(sidebar.wholes, 1);
    assert_eq!(sidebar.line(), view.sidebar(NOW).as_ref());
}

#[test]
fn a_visiting_session_stays_in_its_home_project_on_a_third_computer() {
    let run = tempfile::tempdir().unwrap();
    let member = |name: &str, key| Member { id: None, key, address: None, name: name.into(), kind: ComputerKind::Machine };
    let home = member("A", PEER);
    let a = home.computer().id;
    let host = [3; 32];
    let roster = Roster { here: Some([1; 32]), main: Some(PEER), name: "C".into(), members: vec![home, member("B", host)] };
    let bridge = BridgeAdmission { release: PreparedRelease { version: "0.8.0".into(), sha256: "fixture".into() }, local_trial: false };
    let (reader, _published) = controlled_reader(run.path().to_owned(), roster, bridge, NOW);
    let mut view = (*reader.view()).clone();
    let copy = |sessions, projects| Arc::new(ListCopy::new(NOW, NOW, Lists {
        sessions, projects, waiting: vec![], queues: vec![], catalog: Catalog::default(),
        agent_signed_in: None, accounts: None, asked: None, bots: None, pull_reason: None,
    }));
    let projects = || vec![Project { directory: "/work/app".into(), facts: project("App", 2) }];
    let stays = there("ses_here", "Here", json!({"kind":"project","project":"/work/app"}));
    let goes = |visiting| {
        let mut facts = json!({"kind":"project","project":"/work/app","updated":10});
        if visiting { facts["home"] = json!({"computer":a,"name":"A","trip":"trip_1"}); }
        there("ses_away", "Away", facts)
    };
    let key = format!("{a}:/work/app");
    view.lists.insert(PEER, copy(vec![goes(false), stays.clone()], projects()));
    let first = view.sidebar(NOW).unwrap();
    let shown = first.projects[&key].shown.clone();
    assert_eq!(shown.as_ref().unwrap().len(), 2);
    view.lists.insert(PEER, copy(vec![stays], projects()));
    view.lists.insert(host, copy(vec![goes(true)], vec![]));
    let third = view.sidebar(NOW).unwrap();
    assert_eq!(third.sessions["ses_away"].project.as_ref(), Some(&key));
    assert_eq!(third.projects[&key].shown, shown);
    assert_eq!(third.projects[&key].total, first.projects[&key].total);
    assert_eq!(third.projects[&key].computer.as_ref().unwrap().name, "A");
    assert_eq!(third.sessions["ses_away"].computer.as_ref().unwrap().name, "B");
    assert_eq!(third.projects.len(), 1);

    // B can be heard first, and an edit from B must still update A's page.
    Arc::make_mut(&mut view.roster).members.reverse();
    let mut local = LocalList { epoch: "C".into(), seq: 1, needs_you: Some(vec![]), ..Default::default() };
    local.sessions.insert("ses_chat".into(), here("chat", "Chat", json!({})));
    view.local = Arc::new(Local { list: Some(local), ..(*view.local).clone() });
    let mut sidebar = MergedList::new(Beside::BotsApart);
    sidebar.next(&view, NOW);
    assert_eq!(sidebar.line().unwrap().projects[&key].shown, shown);
    let change = Arc::make_mut(view.lists.get_mut(&host).unwrap());
    change.at += 1;
    Arc::make_mut(&mut change.value.sessions[0]).facts.asked = Some(11.into());
    sidebar.next(&view, NOW);
    assert_eq!(sidebar.line().unwrap().projects[&key].asking, Number::from(1));
    assert_eq!(sidebar.wholes, 1);
    let mut fresh = MergedList::new(Beside::BotsApart);
    fresh.next(&view, NOW);
    assert_eq!(sidebar.line(), fresh.line());
}
