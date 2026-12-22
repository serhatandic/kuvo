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
        Arc::new(ListCopy {
            at: NOW,
            seen: NOW,
            value: Lists {
                sessions: rows,
                projects: vec![Project { directory: "/work/peer".into(), facts: project("Peer", 1) }],
                waiting: vec![serde_json::from_value(json!({"session": "ses_there2", "since": 20, "asks": {"kind": "question", "summary": "asks there"}, "actions": []})).unwrap()],
                queues: vec![],
                catalog: Catalog::default(),
                agent_signed_in: None,
                bots: None,
                pull_reason: Some("signed out".into()),
            },
        })
    };
    view.lists.insert(PEER, copy(vec![there("ses_there1", "Over there", json!({})), there("ses_there2", "Also there", json!({"unread": 5, "asked": 20}))]));
    let set = |view: &mut View, list: &LocalList| {
        view.local = Arc::new(Local { list: Some(list.clone()), ..(*view.local).clone() });
    };
    set(&mut view, &list);

    let mut merged = MergedList::default();
    let mut told = BTreeMap::new();
    let step = |merged: &mut MergedList, told: &mut BTreeMap<String, Facts>, view: &View| {
        let next = merged.next(view, NOW);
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
    // (The other computer's parts are in the list: its project, archived row, ask and reason.)
    let line = merged.line().unwrap();
    assert!(line.projects.keys().any(|key| key.contains("peer")), "{:?}", line.projects.keys());
    assert_eq!(line.archived_groups.len(), 3);
    assert_eq!(line.needs_you.len(), 1);
    assert_eq!(line.pull_reasons.as_ref().map(BTreeMap::len), Some(1));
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
            waiting: vec![], queues: vec![], catalog: Catalog::default(), agent_signed_in: None, bots: None, pull_reason: None,
        };
        view.lists.insert(PEER, Arc::new(ListCopy { at: NOW, seen: NOW, value }));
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
    view.lists.insert(PEER, Arc::new(ListCopy { at: then, seen: then, value: Lists {
        sessions: vec![there("ses_sandbox", "On the sandbox", json!({}))],
        projects: vec![], waiting: vec![], queues: vec![], catalog: Catalog::default(),
        agent_signed_in: None, bots: None, pull_reason: None,
    } }));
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
    assert!(!away(&view));
    // Its plan is paused or ended: away.
    view.rental_plans = Some(Arc::new([(PEER, plan("paused"))].into()));
    assert!(away(&view));
}
