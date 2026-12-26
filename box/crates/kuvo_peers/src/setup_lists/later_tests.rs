//! Another computer's Kuvo is later than this one's: what it tells is read without what it added,
//! and it never has to send it whole again for that.
use kuvo_protocol::later::Shaped;
use kuvo_protocol::later_cases::{Added, cases, sample};

use super::*;

const KEY: ComputerKey = [7; 32];

fn other_computer() -> Roster {
    let other = crate::directory::Member {
        id: None, key: KEY, address: Some([8; 16]), name: "Other".into(), kind: crate::session::ComputerKind::Machine,
    };
    Roster { here: None, name: "Here".into(), main: None, members: vec![other] }
}

fn mail(value: Value) -> relay::Event {
    relay::Event::Mail { from: [8; 16], key: KEY, envelope: envelope(value) }
}

fn start(run: &Path) -> Resident {
    Resident::load(run.to_owned(), other_computer(), None)
}

/// A group of put away conversations as a later Kuvo says it: a row, its action and the group each
/// have something this one doesn't know.
fn archive(rows: usize) -> Value {
    let mut group = sample(ArchiveGroup::SHAPE, true);
    let mut row = group["rows"][0].clone();
    row["actions"][0]["fromLater"] = json!({"more": [1]});
    let row = |n: usize| {
        let mut row = row.clone();
        row["id"] = json!(format!("ses_{n}"));
        row["fromLater"] = json!(n);
        row
    };
    group["rows"] = (0..rows).map(row).collect();
    group["fromLater"] = json!(true);
    json!({"groups": [group], "fromLater": 1})
}

fn at(mut copy: Value, at: Millis) -> Value {
    copy["at"] = json!(at);
    copy
}

#[test]
fn a_later_computers_archive_is_never_asked_for_whole_again() {
    let run = tempfile::tempdir().unwrap();
    let mut here = start(run.path());
    let before = archive(40);
    assert!(here.receive(mail(json!({"archiveCopy": at(before.clone(), 10)})), 10).unwrap().reply.is_none());
    let rows = |here: &Resident| here.view.archive_copies[&KEY].value.groups[0].rows.len();
    assert_eq!(rows(&here), 40);

    // One put away since: only that is sent, and it fits what's here, also after a restart.
    let after = archive(41);
    let bytes = |copy: &Value| serde_json::to_vec(copy).unwrap();
    let change = crate::copy_delta::between(&bytes(&before), &bytes(&after)).unwrap();
    for mut here in [start(run.path()), here] {
        let taken = here.receive(mail(json!({"archiveCopy": {"delta": change.clone(), "at": 20}})), 20).unwrap();
        assert!(taken.reply.is_none(), "asked for it whole");
        assert_eq!(rows(&here), 41);
        // The sender started again: it offers what it has by its digest.
        let digest = encode(&Sha256::digest(bytes(&after)));
        let same = here.receive(mail(json!({"archiveAt": 30, "copyDigest": digest})), 30).unwrap();
        assert!(same.reply.is_none(), "asked for it whole");
    }
    // This computer's next Kuvo has what this one left out, from its own copy.
    let kept = start(run.path()).view.archive_copies[&KEY].bytes().unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&kept).unwrap()["groups"], after["groups"]);
}

/// 0.7.2 and the betas of 0.8.0 kept it in a file with its changes beside it. That computer is off, so
/// nothing brings it again: what's archived on it is there after the update too.
#[test]
fn an_archive_kept_by_an_earlier_kuvo_is_there_while_its_computer_is_off() {
    let home = tempfile::tempdir().unwrap();
    let run = home.path().join("run");
    let mut earlier = super::copy_changes::CopyChanges::default();
    let copy = |rows, at| Copy::<Archives>::read(at, at, &archive(rows)).unwrap();
    let bytes = |copy: &Copy<Archives>| copy.bytes().unwrap().to_vec();
    let (first, then) = (copy(4, 10), copy(5, 20));
    let change = crate::copy_delta::between(&bytes(&first), &bytes(&then)).unwrap();
    earlier.keep(&run, KEY, "archives-v1.json", &first, super::copy_changes::Since::Whole).unwrap();
    earlier.keep(&run, KEY, "archives-v1.json", &then, super::copy_changes::Since::Change(change)).unwrap();
    let rows = || start(&run).view.archive_copies.get(&KEY).map(|copy| copy.value.groups[0].rows.len());
    assert_eq!(rows(), Some(5));
    kuvo_store::replaced::remove(home.path()).unwrap();
    assert!(!copy_path(&run, &KEY, "archives-v1.json").exists());
    assert_eq!(rows(), Some(5), "its files went before all of it was here");
}

#[test]
fn what_a_computer_asks_for_names_what_it_has_and_is_asked_once() {
    let run = tempfile::tempdir().unwrap();
    let copy = archive(40);
    let digest = encode(&Sha256::digest(serde_json::to_vec(&copy).unwrap()));
    start(run.path()).receive(mail(json!({"archiveCopy": at(copy, 10)})), 10).unwrap();
    // The other started again since, and so did this one: its revision here is the earlier one.
    let mut here = start(run.path());
    let asked = |here: &mut Resident, said: Value, now| here.receive(mail(said), now).unwrap().reply.map(|(_, reply)| Value::Object(reply.0));
    assert_eq!(asked(&mut here, json!({"archiveAt": 20}), 20), Some(json!({"at": 20, "ask": "archive", "has": {"archiveCopy": digest}})));
    assert_eq!(asked(&mut here, json!({"archiveAt": 20}), 21), None, "it's on its way");
    assert_eq!(asked(&mut here, json!({"archiveAt": 20}), 20 + COPY_ASKED).unwrap()["ask"], "archive", "it never came");
    // Confirmed, it's asked for at once when something else is missed.
    let now = 30 + COPY_ASKED;
    assert_eq!(asked(&mut here, json!({"archiveAt": now, "copyDigest": digest}), now), None);
    assert_eq!(asked(&mut here, json!({"archiveAt": now}), now), None);
    assert_eq!(asked(&mut here, json!({"archiveAt": now + 1}), now + 1).unwrap()["has"]["archiveCopy"], digest);
}

#[test]
fn a_later_computers_notices_are_confirmed_by_their_digest() {
    let run = tempfile::tempdir().unwrap();
    let mut here = start(run.path());
    let copy = json!({"notices": [
        {"id": "a", "at": 1, "notice": {"category": "update", "title": "Codex update", "fromLater": 1}},
        {"id": "b", "at": 2, "notice": {"category": "update", "title": "Claude Code update"}},
    ], "telling": true});
    here.receive(mail(json!({"noticeCopy": at(copy.clone(), 10)})), 10).unwrap();
    let digest = encode(&Sha256::digest(serde_json::to_vec(&copy).unwrap()));
    for (mut here, now) in [(start(run.path()), 20), (here, 30)] {
        let same = here.receive(mail(json!({"noticeAt": now, "copyDigest": digest})), now).unwrap();
        assert!(same.reply.is_none(), "asked for them whole");
        assert_eq!(here.view.notice_copies[&KEY].value.notices.len(), 2);
    }
}

#[test]
fn a_mark_from_later_leaves_the_others() {
    let run = tempfile::tempdir().unwrap();
    let mut here = start(run.path());
    let marks = json!({"at": 12, "marks": {"a": {"state": "seen"}, "b": {"state": "snoozed"}}});
    assert!(here.receive(mail(json!({"noticeMarks": marks})), 12).unwrap().bell_changed);
    assert!(here.receive(mail(json!({"noticeMarksAt": 12})), 13).unwrap().reply.is_none());
}

/// Lists with two rows of each kind, `row` between them.
fn lists_with(kind: &str, row: Value, beside: &Value) -> Value {
    let mut lists = json!({"sessions": [], "projects": [], "waiting": [], "queues": [],
        "catalog": {"offered": {"known": {"engine": true, "agents": true}, "models": []}, "agents": []}});
    if kind == "bots" {
        lists["bots"] = json!({"a": beside, "b": row, "c": beside});
    } else {
        let named = |row: &Value, id: &str| {
            let mut row = row.clone();
            if kind == "sessions" {
                row["id"] = json!(id);
            }
            row
        };
        lists[kind] = json!([named(beside, "ses_a"), named(&row, "ses_b"), named(beside, "ses_c")]);
    }
    lists
}

#[test]
fn one_row_from_later_never_takes_a_computers_lists_with_it() {
    use kuvo_protocol::routes::types::GetKuvoBotsStatus200BotsItemNow;
    use lists::{Ask, Facts, ProjectFacts, Queue};
    let rows = |lists: &Lists| lists.sessions.len() + lists.projects.len() + lists.waiting.len() + lists.queues.len() + lists.bots.as_ref().map_or(0, BTreeMap::len);
    let kinds: [(&str, &str, Value, &'static kuvo_protocol::shape::Shape); 5] = [
        ("sessions", "facts", json!({"id": "", "actions": []}), Facts::SHAPE),
        ("projects", "facts", json!({"directory": "/work"}), ProjectFacts::SHAPE),
        ("waiting", "asks", json!({"session": "ses_a", "since": 1, "actions": []}), Ask::SHAPE),
        ("queues", "queue", json!({"session": "ses_a", "actions": []}), Queue::SHAPE),
        ("bots", "now", json!({"session": "ses_a"}), GetKuvoBotsStatus200BotsItemNow::SHAPE),
    ];
    for (kind, field, around, shape) in kinds {
        cases(shape, false, &mut |case| {
            let row = |said: &Value| {
                let mut row = around.clone();
                row[field] = said.clone();
                row
            };
            let said = lists_with(kind, row(&case.later), &row(&case.good));
            let change = {
                let mut change = said.clone();
                change["base"] = json!(1);
                change["at"] = json!(2);
                change
            };
            let read = Lists::read(&said).unwrap_or_else(|error| panic!("{kind} {:?}: {error}\n{}", case.steps, case.later));
            delta::Delta::deserialize(&change).unwrap_or_else(|error| panic!("{kind} {:?}: {error}\n{}", case.steps, case.later));
            match rows(&read) {
                3 => {}
                2 if case.added != Added::Field => println!("{kind}: a row without {:?}", case.steps),
                n => panic!("{kind} {:?}: {n} rows\n{}", case.steps, case.later),
            }
        });
    }
}

/// A computer that updates has what it left out before, for one more list, and no more than one.
#[test]
fn lists_read_in_part_are_asked_for_once_after_an_update() {
    let run = tempfile::tempdir().unwrap();
    let facts = json!({"kind": "chat", "directory": "/scratch", "created": 1, "updated": 2, "fromLater": 1});
    let said = lists_with("sessions", json!({"id": "", "actions": [], "facts": facts}), &json!({"id": "", "actions": [], "facts": facts}));
    let features = |here: &mut Resident| {
        Arc::make_mut(&mut here.view.announced).insert(encode(&KEY), Announcement {
            at: 1, heard: Some(1), features: Some(vec![delta::FEATURE.into()]), ..Announcement::default()
        });
    };
    let ack = |here: &mut Resident, value: Value, now| {
        let reply = here.receive(mail(value), now).unwrap().list_reply;
        reply.map(|(_, envelope)| envelope.0["setupListsAck"].clone())
    };
    let check = json!({"setupListsAt": 10});
    let mut here = start(run.path());
    features(&mut here);
    here.receive(mail(json!({"setupLists": at(said.clone(), 10)})), 10).unwrap();
    assert_eq!(here.view.lists[&KEY].value.sessions.len(), 3);
    assert_eq!(ack(&mut here, check.clone(), 11), None);
    // The same Kuvo again: it's what it can read.
    assert_eq!(ack(&mut start(run.path()), check.clone(), 12), None);

    let path = copy_path(run.path(), &KEY, LIST_FILE);
    let mut kept = kept::read::<Value>(&path).unwrap();
    kept["short"] = json!("an earlier Kuvo");
    kept::write(&path, &kept).unwrap();
    let mut updated = start(run.path());
    features(&mut updated);
    assert_eq!(updated.view.lists[&KEY].value.sessions.len(), 3, "shown until then");
    updated.receive(mail(check.clone()), 13).unwrap();
    assert_eq!(updated.view.lists[&KEY].at, 0);
    // One that just started offers to send only what differs: not enough here, whatever that is.
    let same = json!({"setupListsCheck": delta::Check::of(&updated.view.lists[&KEY].value, 14)});
    assert_eq!(ack(&mut updated, same, 14), Some(json!(0)));
    updated.receive(mail(json!({"setupLists": at(said, 20)})), 20).unwrap();
    assert_eq!(updated.view.lists[&KEY].at, 20);
    let again = start(run.path());
    assert_eq!(again.view.lists[&KEY].at, 20, "asked for once");
}

/// Its fingerprint is of all it told, so only the version that read it can tell what it left out.
#[test]
fn a_later_computers_models_are_asked_for_once_more_after_an_update_here() {
    let run = tempfile::tempdir().unwrap();
    let mut told = serde_json::to_value(lists::ToldModels::new(lists::Catalog::default())).unwrap();
    told["at"] = json!(1);
    told["catalog"]["agents"] = json!([{"id": "codex", "name": "Codex"}, {"later": 1}]);
    let named = json!({"modelsAre": told["fingerprint"]});
    let mut here = start(run.path());
    here.receive(mail(json!({"models": told})), 10).unwrap();
    assert_eq!(here.view.models[&KEY].catalog.agents.len(), 1, "what it can read stays");
    for mut here in [start(run.path()), here] {
        assert!(here.receive(mail(named.clone()), 20).unwrap().reply.is_none(), "asked again by the version that read it");
    }
    let file = copy_path(run.path(), &KEY, MODELS_FILE);
    let mut kept = kept::read::<Value>(&file).unwrap();
    kept["short"] = json!("0.0.1");
    kept::write(&file, &kept).unwrap();
    let mut updated = start(run.path());
    assert!(updated.receive(mail(named.clone()), 30).unwrap().reply.is_some());
    assert!(updated.receive(mail(named), 40).unwrap().reply.is_none(), "once");
}
