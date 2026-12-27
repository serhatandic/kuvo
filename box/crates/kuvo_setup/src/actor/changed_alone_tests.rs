use super::*;
use crate::model::Entry;

/// Two copies of one setup: as it was, and as its main went on without anyone there.
async fn copies() -> (tempfile::TempDir, Files, Link, Link) {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("box");
    crate::SetupRuntime::prepare(&home, "Studio".into(), false, None).await.unwrap();
    let files = Files::new(home);
    let link: Link = files.link().unwrap().unwrap();
    let own = link.member_list().unwrap().boxes[0].key.clone();
    let with = |sequence, rows: Value| {
        let mut link = link.clone();
        for (kind, value) in rows.as_object().unwrap() {
            let kind = serde_json::from_value(json!(kind)).unwrap();
            link.shared.insert(kind, Entry { sequence, value: value.clone(), offline_edits: None });
        }
        link
    };
    let label = |id: &str, name: &str| json!({"id": id, "name": name, "color": "sky"});
    let older = with(7, json!({
        "setupNames": {(&own): "Studio"},
        "setupInstructions": {"text": "Use npm."},
        "setupQueueUse": {"enabled": true},
        "queueLabels": {"labels": [label("lbl_a", "Kept"), label("lbl_b", "Gone")], "removed": []},
        "setupSubagents": {"agents": {"Tester": {"prompt": "Test."}}},
    }));
    let later = with(9, json!({
        "setupNames": {(&own): "Studio Mini"},
        "setupInstructions": {"text": "Use pnpm."},
        "setupQueueUse": {"enabled": true},
        "queueLabels": {"labels": [label("lbl_a", "Kept"), label("lbl_c", "New")], "removed": ["lbl_b"]},
        "setupSubagents": {"agents": {"Tester": {"prompt": "Test."}, "Writer": {"prompt": "Write."}}},
        "setupTimeZone": {"zone": "Europe/Istanbul"},
    }));
    (root, files, older, later)
}

#[tokio::test]
async fn whats_kept_for_a_new_main_is_each_change_it_never_heard_of_and_what_it_was_changed_from() {
    let (_root, files, older, later) = copies().await;
    let own = later.member_list().unwrap().boxes[0].key.clone();
    let none = Outcomes::new();
    let mut next = older.clone();
    note(&files, &later, &mut next, &none).unwrap();
    let kept = &next.extra[FIELD];
    let was = |value: Value| fingerprint(&value);
    assert_eq!(kept["kinds"]["setupNames"], json!({(own): {"was": was(json!("Studio")), "now": "Studio Mini"}}));
    assert_eq!(kept["kinds"]["setupInstructions"], json!({"text": {"was": was(json!("Use npm.")), "now": "Use pnpm.", "from": 7}}));
    assert_eq!(kept["kinds"]["queueLabels"].as_object().unwrap().keys().collect::<Vec<_>>(), ["lbl_b", "lbl_c"]);
    assert_eq!(kept["kinds"]["queueLabels"]["lbl_b"]["now"], Value::Null);
    assert_eq!(kept["kinds"]["setupSubagents"], json!({"Writer": {"was": was(Value::Null), "now": {"prompt": "Write."}}}));
    assert_eq!(kept["kinds"].as_object().unwrap().len(), 4, "what's the same isn't kept, nor a first time zone: {kept}");

    // A third one takes over from an older copy still, before the second was told: what was made last counts.
    let mut second = next.clone();
    let value = |text: &str, sequence| Entry { sequence, value: json!({"text": text}), offline_edits: None };
    second.shared.insert(SharedKind::SetupInstructions, value("Use npm.", 7));
    let mut third = second.clone();
    third.shared.insert(SharedKind::SetupInstructions, value("Use yarn.", 5));
    note(&files, &second, &mut third, &none).unwrap();
    assert_eq!(third.extra[FIELD]["kinds"]["setupInstructions"], json!({"text": {"was": was(json!("Use yarn.")), "now": "Use pnpm.", "from": 5}}));

    // The second had changed it and put it back: that's the later one, whatever the third has.
    for text in ["Use yarn.", "Use npm."] {
        let mut second = second.clone();
        second.shared.insert(SharedKind::SetupInstructions, value("Use npm.", 9));
        let mut third = second.clone();
        third.shared.insert(SharedKind::SetupInstructions, value(text, 5));
        note(&files, &second, &mut third, &none).unwrap();
        assert_ne!(third.extra[FIELD]["kinds"]["setupInstructions"]["text"]["now"], "Use pnpm.", "{text}");
        assert_eq!(aside(&files).last(), Some(&json!(["setupInstructions", "text", "Use pnpm."])));
    }

    // One that knows it all, or more, is told nothing.
    let mut same = later.clone();
    note(&files, &later, &mut same, &none).unwrap();
    let mut further = later.clone();
    note(&files, &older, &mut further, &none).unwrap();
    assert!(!same.extra.contains_key(FIELD) && !further.extra.contains_key(FIELD));
}

#[tokio::test]
async fn a_value_the_new_main_changed_apart_from_this_one_is_not_told_as_if_it_had_been_changed_from_it() {
    let (_root, files, older, later) = copies().await;
    let kind = SharedKind::SetupInstructions;
    let outcomes = |operation: &str| -> Outcomes {
        serde_json::from_value(json!({(operation): {"kind": kind, "epoch": 1, "sequence": 7, "baseRevision": 6, "proposal": "x", "status": "committed"}})).unwrap()
    };
    let (mut before, mut next) = (later.clone(), older.clone());
    before.shared_outcomes = outcomes("here");
    note(&files, &before, &mut next, &outcomes("there")).unwrap();
    assert!(next.extra[FIELD]["kinds"].get("setupInstructions").is_none());
    let mut next = older.clone();
    note(&files, &before, &mut next, &outcomes("here")).unwrap();
    assert!(next.extra[FIELD]["kinds"].get("setupInstructions").is_some());
}

/// The new main's copy has its own label in it already, as where a third computer took over from it.
#[tokio::test]
async fn labels_added_on_two_mains_are_both_kept() {
    let (_root, files, older, later) = copies().await;
    let label = |id: &str, name: &str| json!({"id": id, "name": name, "color": "sky"});
    let outcomes = |operation: &str| -> Outcomes {
        serde_json::from_value(json!({(operation): {"kind": "queueLabels", "epoch": 1, "sequence": 8, "baseRevision": 7, "proposal": "x", "status": "committed"}})).unwrap()
    };
    let with = |link: &Link, sequence, operation: &str, labels: Vec<Value>, removed: Value| {
        let mut link = link.clone();
        link.shared.insert(SharedKind::QueueLabels, Entry { sequence, value: json!({"labels": labels, "removed": removed}), offline_edits: None });
        link.shared_outcomes = outcomes(operation);
        link
    };
    let before = with(&later, 8, "here", vec![label("lbl_a", "Kept"), label("lbl_b", "Gone"), label("lbl_c", "New"), label("lbl_d", "Same")], json!([]));
    for sequence in [8, 9] {
        let mut next = with(&older, sequence, "there", vec![label("lbl_a", "Renamed"), label("lbl_e", "Same"), label("lbl_f", "Theirs")], json!(["lbl_b"]));
        let there = next.shared_outcomes.clone();
        note(&files, &before, &mut next, &there).unwrap();
        assert_eq!(next.extra[FIELD]["kinds"]["queueLabels"], json!({"lbl_c": {"was": fingerprint(&Value::Null), "now": label("lbl_c", "New")}}));
        assert!(aside(&files).contains(&json!(["queueLabels", "lbl_a", label("lbl_a", "Kept")])));
        // What waits to be told of one of them is the later: a deletion adds nothing, and a new name is added.
        let waits = |now: Value| {
            let mut next = with(&older, sequence, "there", vec![label("lbl_a", "Kept"), label("lbl_b", "Gone"), label("lbl_d", "Same")], json!([]));
            let (setup, was) = (next.setup().unwrap().position.id.clone(), fingerprint(&label("lbl_c", "New")));
            next.extra.insert(FIELD.into(), json!({"setup": setup, "since": 1, "kinds": {"queueLabels": {"lbl_c": {"was": was, "now": now}}}}));
            note(&files, &before, &mut next, &outcomes("there")).unwrap();
            next.extra.get(FIELD).and_then(|kept| Some(kept["kinds"]["queueLabels"].get("lbl_c")?["now"].clone()))
        };
        assert_eq!((waits(Value::Null), waits(label("lbl_c", "Newer"))), (None, Some(label("lbl_c", "Newer"))));
        // One deleted here that the other main has still.
        let deleted = with(&later, 8, "here", vec![label("lbl_a", "Kept")], json!(["lbl_b"]));
        let mut next = with(&older, sequence, "there", vec![label("lbl_a", "Kept"), label("lbl_b", "Gone")], json!([]));
        note(&files, &deleted, &mut next, &outcomes("there")).unwrap();
        assert_eq!(aside(&files).last(), Some(&json!(["queueLabels", "lbl_b", null])));
        // An older copy of the main's own adds nothing.
        let mut next = with(&older, sequence, "here", vec![label("lbl_a", "Kept")], json!([]));
        note(&files, &before, &mut next, &outcomes("here")).unwrap();
        assert!(next.extra.get(FIELD).is_none_or(|kept| kept["kinds"].get("queueLabels").is_none()));
    }
}

#[tokio::test]
async fn what_the_main_refuses_takes_nothing_else_along_and_what_is_kept_ends() {
    let root = tempfile::tempdir().unwrap();
    let (main, _) = super::super::replication::marketplace_replication_tests::pair(root.path()).await;
    let (mut main, _) = main.owner(None).unwrap();
    main.lease.hold(&main.link);
    let position = main.link.setup().unwrap().position.clone();
    let desk = main.roster().unwrap().boxes.into_iter().find(|peer| peer.key != position.primary).unwrap().key;
    // The other computer was given the name this one has, which this one keeps by its own name.
    let own = main.own().unwrap().public.clone();
    let taken = main.roster().unwrap().boxes.into_iter().find(|peer| peer.key == own).unwrap().name;
    let was = fingerprint(&Value::Null);
    let kept = |since: u64, names: Value| json!({"setup": position.id, "since": since, "kinds": {"setupNames": names}});
    let mut next = main.link.clone();
    next.extra.insert(FIELD.into(), kept(lease::wall(), json!({
        (&desk): {"was": was, "now": taken}, (&own): {"was": was, "now": taken},
    })));
    main.commit(next).await.unwrap();
    for _ in 0..2 {
        main.changed_alone.next = None;
        main.tell_changed_alone().await.unwrap();
    }
    assert_eq!(main.link.value(SharedKind::SetupNames).unwrap()[&own], json!(taken));
    main.changed_alone.next = None;
    main.tell_changed_alone().await.unwrap();
    assert!(main.link.extra[FIELD]["kinds"]["setupNames"].get(&own).is_none(), "it's there");
    assert!(main.link.value(SharedKind::SetupNames).unwrap()[&desk].is_null());

    let mut next = main.link.clone();
    next.extra.insert(FIELD.into(), kept(1, json!({(&desk): {"was": was, "now": "Late"}})));
    main.commit(next).await.unwrap();
    assert_eq!(main.tell_changed_alone().await.unwrap(), None);
    assert!(!main.link.extra.contains_key(FIELD));
}

/// This main computer started from `older` (kind by kind), without what `alone` has.
async fn took_over(main: &mut Owner, older: Value, alone: Value) {
    for (kind, value) in older.as_object().unwrap() {
        main.save(serde_json::from_value(json!(kind)).unwrap(), value.clone(), None, None).await.unwrap();
    }
    let (mut before, mut next) = (main.link.clone(), main.link.clone());
    for (kind, value) in alone.as_object().unwrap() {
        let entry = before.shared.get_mut(&serde_json::from_value(json!(kind)).unwrap()).unwrap();
        (entry.sequence, entry.value) = (entry.sequence + 1, value.clone());
    }
    note(&main.files, &before, &mut next, &Outcomes::new()).unwrap();
    main.commit(next).await.unwrap();
}

async fn told(main: &mut Owner) {
    for _ in 0..2 {
        main.changed_alone.next = None;
        main.tell_changed_alone().await.unwrap();
    }
    assert!(!main.link.extra.contains_key(FIELD), "nothing is left to tell");
}

fn aside(files: &Files) -> Vec<Value> {
    let kept = files.read::<Value>("run/settings-not-taken.json").unwrap().unwrap_or_default();
    kept["rows"].as_array().into_iter().flatten().map(|row| json!([row["kind"], row["field"], row["value"]])).collect()
}

/// Told while the main computer's newer save was still on its way here.
#[tokio::test]
async fn a_late_change_made_alone_never_takes_the_place_of_a_newer_save() {
    let root = tempfile::tempdir().unwrap();
    let (main, member) = super::super::replication::marketplace_replication_tests::pair(root.path()).await;
    let ((mut main, _), (mut member, _)) = (main.owner(None).unwrap(), member.owner(None).unwrap());
    main.lease.hold(&main.link);
    let from = member.own().unwrap().public.clone();
    let text = |text: &str| json!({"text": text});
    let on = |enabled: bool| json!({"enabled": enabled});
    for (kind, was, alone, newer) in [
        (SharedKind::SetupInstructions, text("Use npm."), text("From the one alone."), vec![text("Newer.")]),
        // (Off and on again: the last word is on.)
        (SharedKind::SetupQueueUse, on(true), on(false), vec![on(false), on(true)]),
    ] {
        main.save(kind, was, None, None).await.unwrap();
        member.link.shared = main.link.shared.clone();
        let present = fields(&member.files, &member.link, kind).unwrap();
        let changes = alone.as_object().unwrap().clone();
        for value in &newer {
            main.save(kind, value.clone(), None, None).await.unwrap();
        }
        member.change_again(kind, &present, changes.clone()).await.unwrap();
        let act = member.pending_act().unwrap();
        assert_eq!(main.answer_to(&from, &act).await["status"], 409, "{act}");
        assert_eq!(main.link.value(kind), newer.last(), "the newer one stays");

        // On what the main computer has now, it's taken.
        member.forwarding = Default::default();
        member.link.shared = main.link.shared.clone();
        member.change_again(kind, &present, changes).await.unwrap();
        let act = member.pending_act().unwrap();
        assert_eq!(main.answer_to(&from, &act).await["status"], 200, "{act}");
        assert_eq!(main.link.value(kind), Some(&alone));
        member.forwarding = Default::default();
    }
}

/// The person changes the same here while what was made alone still waits: theirs is the newer.
#[tokio::test]
async fn a_change_made_alone_never_replaces_one_just_made_here() {
    let root = tempfile::tempdir().unwrap();
    let (main, member) = super::super::replication::marketplace_replication_tests::pair(root.path()).await;
    let ((mut main, _), (mut member, _)) = (main.owner(None).unwrap(), member.owner(None).unwrap());
    let kind = SharedKind::SetupInstructions;
    main.lease.hold(&main.link);
    main.save(kind, json!({"text": "Use npm."}), None, None).await.unwrap();
    member.link.shared = main.link.shared.clone();
    let (reply, mut answer) = oneshot::channel();
    member.instructions("Just now.".into(), None, reply).await;
    let present = fields(&member.files, &member.link, kind).unwrap();
    member.change_again(kind, &present, Fields::from_iter([("text".into(), json!("From before."))])).await.unwrap();
    assert!(answer.try_recv().is_err(), "it's still on its way");
    assert_eq!(member.pending_act().unwrap()["body"]["text"], "Just now.");
}

#[tokio::test]
async fn what_the_new_main_deleted_or_set_again_stays_so_and_what_loses_is_kept_to_read() {
    let root = tempfile::tempdir().unwrap();
    let (main, _) = super::super::replication::marketplace_replication_tests::pair(root.path()).await;
    let (mut main, _) = main.owner(None).unwrap();
    main.lease.hold(&main.link);
    let label = |id: &str, name: &str| json!({"id": id, "name": name, "color": "sky"});
    let labels = |labels: Vec<Value>, removed: Value| json!({"labels": labels, "removed": removed});
    let agents = |agents: Value, retired: Value| json!({"agents": agents, "retired": retired});
    let (writer, tester) = (json!({"mode": "subagent", "prompt": "Write."}), json!({"mode": "subagent", "prompt": "Test."}));
    took_over(&mut main, json!({
        "queueLabels": labels(vec![label("lbl_a", "Kept")], json!([])),
        "setupSubagents": agents(json!({}), json!(["tester"])),
        "setupInstructions": {"text": "Use npm."},
    }), json!({
        "queueLabels": labels(vec![label("lbl_a", "Kept"), label("lbl_review", "Review"), label("lbl_new", "New")], json!([])),
        // (Tester was deleted long before, and added again by the one alone.)
        "setupSubagents": agents(json!({"Writer": writer, "Tester": tester}), json!(["tester"])),
        "setupInstructions": {"text": "From the one alone."},
    })).await;
    // Each was added here too and deleted. The text was changed and put back.
    for (kind, values) in [
        (SharedKind::QueueLabels, [labels(vec![label("lbl_a", "Kept"), label("lbl_review", "Review")], json!([])), labels(vec![label("lbl_a", "Kept")], json!(["lbl_review"]))]),
        (SharedKind::SetupSubagents, [agents(json!({"Writer": writer}), json!(["tester"])), agents(json!({}), json!(["tester", "writer"]))]),
        (SharedKind::SetupInstructions, [json!({"text": "Newer."}), json!({"text": "Use npm."})]),
    ] {
        for value in values {
            main.save(kind, value, None, None).await.unwrap();
        }
    }
    told(&mut main).await;
    assert_eq!(main.link.value(SharedKind::QueueLabels), Some(&labels(vec![label("lbl_a", "Kept"), label("lbl_new", "New")], json!(["lbl_review"]))));
    assert_eq!(main.link.value(SharedKind::SetupSubagents).unwrap()["agents"], json!({"Tester": tester}));
    assert_eq!(main.link.value(SharedKind::SetupInstructions), Some(&json!({"text": "Use npm."})));
    let mut kept = aside(&main.files);
    kept.sort_by_key(Value::to_string);
    assert_eq!(kept, [
        json!(["queueLabels", "lbl_review", label("lbl_review", "Review")]),
        json!(["setupInstructions", "text", "From the one alone."]),
        json!(["setupSubagents", "Writer", writer]),
    ]);
}

/// The setup's values are the same: only the list of computers isn't.
#[tokio::test]
async fn the_name_of_a_computer_that_was_removed_isnt_a_setting_that_wasnt_taken() {
    let root = tempfile::tempdir().unwrap();
    let (main, _) = super::super::replication::marketplace_replication_tests::pair(root.path()).await;
    let (main, _) = main.owner(None).unwrap();
    let own = main.own().unwrap().public.clone();
    let desk = main.roster().unwrap().boxes.into_iter().find(|peer| peer.key != own).unwrap().key;
    let names = |sequence, name: &str| {
        let mut link = main.link.clone();
        link.shared.insert(SharedKind::SetupNames, Entry { sequence, value: json!({(&own): name, (&desk): "Desk"}), offline_edits: None });
        link
    };
    let without = |mut link: Link| {
        link.shared.get_mut(&SharedKind::MembershipAndAccess).unwrap().value["boxes"].as_array_mut().unwrap().retain(|peer| peer["key"] == own.as_str());
        link
    };
    for (before, mut next) in [(names(7, "Main"), without(names(7, "Main"))), (without(names(8, "Studio")), names(7, "Main")), (names(8, "Studio"), without(names(7, "Main")))] {
        note(&main.files, &before, &mut next, &Outcomes::new()).unwrap();
        assert_eq!(aside(&main.files), Vec::<Value>::new());
    }
}

#[tokio::test]
async fn a_choice_that_loses_is_kept_but_not_the_same_one_nor_what_is_one_computers_own() {
    let (_root, files, older, later) = copies().await;
    let own = crate::choices::of_computer(crate::choices::KEEP_AWAKE, &later.member_list().unwrap().boxes[0].key);
    let choice = |value: Value, by: &str| json!({"value": value, "by": by, "at": by.len()});
    let with = |link: &Link, by: &str, pin: Value| {
        let mut link = link.clone();
        let value = json!({"pin:bot": choice(pin, by), "model": choice(json!("one"), by), (&own): choice(json!(by == "here"), by)});
        link.shared = [(SharedKind::MembershipAndAccess, link.shared[&SharedKind::MembershipAndAccess].clone()), (SharedKind::SetupChoices, Entry { sequence: 7, value, offline_edits: None })].into();
        link
    };
    let mut next = with(&older, "there", json!(2));
    note(&files, &with(&later, "here", json!(1)), &mut next, &Outcomes::new()).unwrap();
    assert_eq!(aside(&files), [json!(["setupChoices", "pin:bot", choice(json!(1), "here")])]);
}

#[tokio::test]
async fn whatever_isnt_taken_is_kept_to_read_once_and_only_the_last_of_them() {
    let root = tempfile::tempdir().unwrap();
    let (main, _) = super::super::replication::marketplace_replication_tests::pair(root.path()).await;
    let (mut main, _) = main.owner(None).unwrap();
    main.lease.hold(&main.link);
    let position = main.link.setup().unwrap().position.clone();
    let desk = main.roster().unwrap().boxes.into_iter().find(|peer| peer.key != position.primary).unwrap().key;
    took_over(&mut main, json!({"setupNames": {(&desk): "Desk"}}), json!({"setupNames": {(&desk): "Named alone"}})).await;
    main.save(SharedKind::SetupNames, json!({(&desk): "Named later"}), None, None).await.unwrap();
    told(&mut main).await;
    assert_eq!(aside(&main.files), [json!(["setupNames", desk, "Named alone"])]);

    // Both had changed it by the time this one took over from the other.
    let outcomes = |operation: &str| -> Outcomes {
        serde_json::from_value(json!({(operation): {"kind": "setupInstructions", "epoch": 1, "sequence": 7, "baseRevision": 6, "proposal": "x", "status": "committed"}})).unwrap()
    };
    let with = |text: &str, operation: &str| {
        let mut link = main.link.clone();
        link.shared.insert(SharedKind::SetupInstructions, Entry { sequence: 7, value: json!({"text": text}), offline_edits: None });
        link.shared_outcomes = outcomes(operation);
        link
    };
    let last = json!(["setupInstructions", "text", "Mine 24"]);
    for text in 0..25 {
        for _ in 0..2 {
            note(&main.files, &with(&format!("Mine {text}"), "here"), &mut with("Theirs", "there"), &outcomes("there")).unwrap();
        }
    }
    let kept = aside(&main.files);
    assert_eq!((kept.len(), kept.last()), (20, Some(&last)));

    // What another version of Kuvo wrote there stays beside it.
    let newer = json!({"formatVersion": 2, "rows": "other"});
    main.files.write("run/settings-not-taken.json", &newer).unwrap();
    note(&main.files, &with("Mine", "here"), &mut with("Theirs", "there"), &outcomes("there")).unwrap();
    assert_eq!(main.files.read::<Value>("run/settings-not-taken-earlier.json").unwrap(), Some(newer));
    assert_eq!(aside(&main.files), [json!(["setupInstructions", "text", "Mine"])]);
}
