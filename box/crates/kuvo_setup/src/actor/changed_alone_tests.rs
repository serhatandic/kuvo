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
    assert_eq!(kept["kinds"]["setupInstructions"], json!({"text": {"was": was(json!("Use npm.")), "now": "Use pnpm."}}));
    assert_eq!(kept["kinds"]["queueLabels"].as_object().unwrap().keys().collect::<Vec<_>>(), ["lbl_b", "lbl_c"]);
    assert_eq!(kept["kinds"]["queueLabels"]["lbl_b"]["now"], Value::Null);
    assert_eq!(kept["kinds"]["setupSubagents"], json!({"Writer": {"was": was(Value::Null), "now": {"prompt": "Write."}}}));
    assert_eq!(kept["kinds"].as_object().unwrap().len(), 4, "what's the same isn't kept, nor a first time zone: {kept}");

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
