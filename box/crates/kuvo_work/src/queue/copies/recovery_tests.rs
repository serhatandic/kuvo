use super::*;

fn base() -> Row {
    let mut a = row("usr_you", "a", 1, "Sow");
    a.item["number"] = 3.into();
    a.item["mentionIndex"] = json!({"body":[],"notes":[],"targets":[]});
    a
}

#[test]
fn a_merge_only_marks_fields_whose_last_decision_left_history() {
    let mut older = base();
    older.item["events"] = json!([{"at":2,"kind":"edited","by":{"user":true},"fields":["title","assignee"]}]);
    let mut newer = base();
    newer.item["events"] = json!([{"at":3,"kind":"handed","by":{"session":"ses_a"}}]);
    for at in 4..53 {
        crate::queue::items::append_event(&mut newer.item,
            json!({"at":at,"kind":"edited","by":{"user":true},"fields":["priority"]}));
    }
    let merged = both_ways(&older, &newer);
    assert_eq!(merged.item["wordsByUser"], 2);
    assert!(merged.item.get("assigneeByUser").is_none());
}

#[test]
fn a_persons_wording_and_handoff_survive_independent_history_trims() {
    let original = base();
    let changed = |computer: &str, field: &str, value: Value| {
        let mut copy = original.clone();
        copy.item[field] = value;
        crate::queue::items::session_links::retire(&mut copy.item,
            &json!({"at":3,"kind":"edited","by":{"user":true},"fields":[field]}), &[]);
        reconcile::record(&original.item, &mut copy.item, computer, 5);
        copy
    };
    let words = changed("lab", "title", json!("Reap"));
    let handoff = changed("desk", "assignee", json!({"kind":"bot", "id":"bot_other"}));
    let merged = both_ways(&words, &handoff);
    assert_eq!(merged.item["wordsByUser"], 3);
    assert_eq!(merged.item["assigneeByUser"], 3);
}

#[test]
fn a_persons_later_handoff_survives_an_older_copy_trimming_its_agent_last() {
    let original = base();
    let mut old = original.clone();
    let agent = json!({"at":2,"kind":"edited","by":{"session":"ses_a"},"fields":["assignee"]});
    old.item["events"] = json!([agent]);
    let mut home = original.clone();
    let person = json!({"at":4,"kind":"handed","by":{"user":true}});
    crate::queue::items::append_event(&mut home.item, person);
    for at in 5..55 {
        crate::queue::items::append_event(&mut home.item,
            json!({"at":at,"kind":"edited","by":{"user":true},"fields":["priority"]}));
    }
    reconcile::record(&original.item, &mut home.item, "home", 54);
    assert_eq!(both_ways(&home, &old).item["assigneeByUser"], 4);
    // Both already trimmed it, and the older decision was retired later.
    crate::queue::items::session_links::retire(&mut old.item, &agent, &[]);
    old.item["events"] = json!([]);
    reconcile::record(&original.item, &mut old.item, "away", 88);
    assert_eq!(both_ways(&home, &old).item["assigneeByUser"], 4);
    let previous = old.item.clone();
    crate::queue::items::session_links::retire(&mut old.item, &json!({"at":7,"kind":"handed","by":{"session":"ses_a"}}), &[]);
    reconcile::record(&previous, &mut old.item, "away", 89);
    assert_eq!(both_ways(&home, &old).item["assigneeByUser"], -7);
}

#[test]
fn a_copy_missing_only_defaults_has_nothing_to_return_after_a_comment() {
    let mut copy = row("usr_you", "a", 1, "Sow");
    copy.item["notes"] = json!([]);
    copy.item["events"] = json!([]);
    copy.item["sessions"] = json!([]);
    let mut main = copy.clone();
    main.item["updated"]["at"] = json!(2);
    main.item["notes"] = json!([{"at":2,"by":{"user":true},"text":"Said once","id":"one","number":1}]);
    main.item["noteSequence"] = json!(1);
    main.item["mentionIndex"] = json!({"body":[],"notes":[[]],"targets":[]});
    main.item["body"] = json!("");
    for key in ["labels", "files", "links"] {
        main.item[key] = json!([]);
    }
    reconcile::record(&copy.item, &mut main.item, "main", 2);
    assert_eq!(reconcile::join(&copy, &main), main);
    assert!(newer_than(vec![copy], &[main]).is_empty());
}

fn next() -> MainMark {
    MainMark {
        setup: "lab".into(),
        term: 2,
        ready: true,
        ..Default::default()
    }
}

#[test]
fn takeover_resolves_numbers_even_when_they_were_given_on_different_branches() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    put_own(&store, vec![base()]);
    let mut b = row("usr_you", "b", 2, "Reap");
    b.item["number"] = 3.into();
    take_over(&store, &next(), Some(Replica::new((1, 7), vec![b]).unwrap())).unwrap();
    let rows = own_rows(&store).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows.iter().filter(|r| r.item["number"] == 3).count(), 1);
    assert_eq!(rows[0].item["number"], 3);
}

#[test]
fn a_number_notice_preserves_the_mention_index() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    let mut b = base();
    b.item["id"] = row("usr_you", "b", 1, "B").item["id"].clone();
    put_own(&store, vec![b]);
    merge_own(&store, vec![base()]).unwrap();
    let items = store.view().unwrap().items(&Place::Own);
    assert_eq!(items[1].notes().len(), 1);
    assert!(crate::queue::mentions::Index::read(&items[1]).is_some());
}

#[test]
fn the_next_main_knows_what_was_deleted_for_good() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (main, peer) = (Store::new(a.path()), Store::new(b.path()));
    write_main(&main, &next()).unwrap();
    let mut removed = base();
    removed.item["removed"] = json!({"at":2,"by":{"user":true}});
    put_own(&main, vec![removed]);
    let first = read_main(&main).unwrap();
    replace_marked(
        &peer,
        Mark {
            setup: "lab".into(),
            main: "main".into(),
            term: 2,
            seq: first.seq,
            check: first.check.clone(),
        },
        own_rows(&main).unwrap(),
    )
    .unwrap();
    let id = base().id().unwrap().to_owned();
    main.change(|| {
        main.put_fence(kuvo_store::work_queue::Fence::Deleted, &id, json!({"id":id,"at":2}))?;
        main.save_items(Place::Own, vec![], vec![id.clone()])
    })
    .unwrap();
    let steps = main.steps_since(&first.check).unwrap().unwrap();
    let diffs: Vec<Diff> = steps.into_iter().map(|s| serde_json::from_value(s).unwrap()).collect();
    assert_eq!(take_steps(&peer, "lab", "main", &diffs).unwrap(), Took::In);
    take_over(&peer, &MainMark { term: 3, ..next() }, None).unwrap();
    merge_own(&peer, vec![base()]).unwrap();
    assert!(own_rows(&peer).unwrap().is_empty());
}

#[test]
fn a_title_after_restore_keeps_the_other_computers_note_and_priority() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (main, peer) = (Store::new(a.path()), Store::new(b.path()));
    let mut mine = base();
    put_own(&main, vec![mine.clone()]);
    put_own(&peer, vec![mine.clone()]);
    let mut theirs = mine.clone();
    theirs.item["priority"] = json!("high");
    theirs.item["notes"] = json!([{"id":"note-a","number":1,"at":2,"by":{"user":true},"text":"Must water"}]);
    theirs.item["updated"]["at"] = 2.into();
    theirs.item["events"] = json!([{"at":2,"by":{"user":true},"kind":"edited","fields":["priority"]}]);
    put_own(&peer, vec![theirs]);
    mine.item["title"] = "Seed".into();
    mine.item["updated"]["at"] = 3.into();
    mine.item["events"] = json!([{"at":3,"by":{"user":true},"kind":"edited","fields":["title"]}]);
    put_own(&main, vec![mine]);
    let later = newer_than(own_rows(&peer).unwrap(), &own_rows(&main).unwrap());
    merge_own(&main, later.clone()).unwrap();
    let kept = own_rows(&main).unwrap();
    assert_eq!(kept[0].item["title"], "Seed");
    assert_eq!(kept[0].item["priority"], "high");
    assert_eq!(kept[0].item["notes"][0]["text"], "Must water");
    assert_eq!(kept[0].item["events"].as_array().unwrap().len(), 2);
    merge_own(&main, later).unwrap();
    assert_eq!(own_rows(&main).unwrap(), kept);
}

#[test]
fn clearing_a_hold_and_assigning_a_number_survive_a_restore_without_updated() {
    let home = tempfile::tempdir().unwrap();
    let peer = Store::new(home.path());
    let mut a = base();
    a.item["sessions"] = json!([{"session":"ses_one","since":1,"held":3}]);
    put_own(&peer, vec![a.clone()]);
    let mut changed = a.clone();
    changed.item["sessions"][0].as_object_mut().unwrap().remove("held");
    changed.item["number"] = 7.into();
    put_own(&peer, vec![changed]);
    let rows = newer_than(own_rows(&peer).unwrap(), &[a]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].item["number"], 7);
    assert!(rows[0].item["sessions"][0]["held"].is_null());
}

#[test]
fn conflicting_titles_keep_the_other_words_once_even_after_another_merge() {
    let mut left = base();
    let mut right = base();
    let mut old = base();
    old.item["updated"]["at"] = json!(9_000_000_000_000i64);
    for (row, title) in [(&mut left, "Sow first"), (&mut right, "Sow later")] {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        put_own(&store, vec![old.clone()]);
        row.item["title"] = title.into();
        put_own(&store, vec![row.clone()]);
        *row = own_rows(&store).unwrap().remove(0);
    }
    let merge = |x: &Row, y: &Row| merged_rows(vec![x.clone()], vec![y.clone()]).remove(0);
    let kept = merge(&left, &right);
    assert_eq!(kept, merge(&right, &left));
    let lost = if kept.item["title"] == "Sow first" {
        "Sow later"
    } else {
        "Sow first"
    };
    assert!(kept.item["notes"].to_string().contains(lost));
    assert_eq!(kept, merge(&kept, &left));
    assert_eq!(kept, merge(&kept, &right));
}

#[test]
fn deleting_one_note_does_not_delete_another_or_restore_a_removed_history_entry() {
    let mut before = base();
    before.item["notes"] = json!([{"id":"old","at":1,"by":{"user":true},"text":"first","number":1}]);
    before.item["events"] = json!([{"kind":"moved","from":"todo","to":"in-progress","by":{"session":"ses_one"},"at":2}]);
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    put_own(&store, vec![before.clone()]);
    let mut deleted = before.clone();
    deleted.item["notes"] = json!([]);
    deleted.item["events"] = json!([{"kind":"note-deleted","noteId":"old","by":{"user":true},"at":3}]);
    put_own(&store, vec![deleted]);
    before.item["notes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"new","at":4,"by":{"user":true},"number":2,"text":"second"}));
    before.item["updated"]["at"] = 4.into();
    merge_own(&store, vec![before]).unwrap();
    let kept = own_rows(&store).unwrap().remove(0);
    assert_eq!(kept.item["notes"].as_array().unwrap().len(), 1);
    assert_eq!(kept.item["notes"][0]["text"], "second");
    assert_eq!(kept.item["events"].as_array().unwrap().len(), 1);
    assert_eq!(kept.item["events"][0]["kind"], "note-deleted");
}

#[test]
fn one_returned_field_costs_one_field_even_with_thousands_of_items_and_comments() {
    let home = tempfile::tempdir().unwrap();
    let peer = Store::new(home.path());
    let mut earlier = base();
    earlier.item["notes"] = json!(
        (1..=2000)
            .map(|n| json!({"number":n,"id":format!("note-{n}"),"by":{"user":true},"at":n,"text":"one comment"}))
            .collect::<Vec<_>>()
    );
    let mut items = vec![earlier.clone()];
    for n in 1..3000 {
        let mut other = base();
        other.item["id"] = format!("wqi_{n:020}").into();
        other.item["number"] = (10 + n).into();
        items.push(other);
    }
    put_own(&peer, vec![earlier.clone()]);
    let mut edited = earlier.clone();
    edited.item["priority"] = "high".into();
    put_own(&peer, vec![edited]);
    let mark = Mark {
        setup: "lab".into(),
        main: "main".into(),
        term: 2,
        seq: 3,
        check: "before".into(),
    };
    items[0].made = (0..1000).map(|n| format!("{n:043}")).collect();
    let mut current = own_rows(&peer).unwrap();
    current[0].made = items[0].made.clone();
    current[0].made.push("missing".to_owned());
    replace_marked(&peer, mark.clone(), current).unwrap();
    replace_marked(&peer, Mark { seq: 4, ..mark }, items).unwrap();
    let reopened = Store::new(home.path());
    let patches = returning(&reopened, "lab", true).unwrap();
    assert_eq!(patches[0][3], json!(["missing"]));
    let bytes = json!({"copyMerge":{"setup":"lab","rows":patches}}).to_string().len();
    assert!(bytes < 290, "a priority change took {bytes} bytes");
    let target = tempfile::tempdir().unwrap();
    let main = Store::new(target.path());
    put_own(&main, vec![earlier]);
    returned(&main, patches).unwrap();
    let result = own_rows(&main).unwrap();
    assert_eq!(result[0].item["priority"], "high");
    assert_eq!(result[0].item["notes"].as_array().unwrap().len(), 2000);
}

#[test]
fn a_note_added_to_an_import_has_a_mention_slot_too() {
    let mut row = base();
    crate::queue::items::number_note(&mut row.item, "Imported as #9".to_owned(), 10);
    let item = store::Item::read(&row.owner, &row.item).unwrap();
    assert!(crate::queue::mentions::Index::read(&item).is_some());
}

#[test]
fn a_field_survives_a_slower_clock_and_an_old_writer_leaving_its_stamp_behind() {
    let mut initial = base();
    let mut left = base();
    let mut right = base();
    initial.item["updated"]["at"] = 1000.into();
    left.item["title"] = json!("First computer");
    right.item["title"] = json!("Second computer");
    reconcile::record(&initial.item, &mut left.item, "a", 4);
    reconcile::record(&initial.item, &mut right.item, "b", 3);
    let joined = reconcile::join(&left, &right);
    assert_eq!(joined.item["title"], "Second computer");
    assert_eq!(joined.item["revisions"]["title"][0], 1001);
    assert_eq!(joined.item["revisions"].as_object().unwrap().len(), 1);
    let mut edit = joined.clone();
    edit.item["title"] = "Earlier release".into();
    edit.item["updated"]["at"] = 5.into();
    let recovered = reconcile::join(&edit, &joined);
    assert_eq!(recovered.item["title"], "Earlier release");
    let mut later = recovered.clone();
    later.item["priority"] = json!("high");
    reconcile::record(&recovered.item, &mut later.item, "c", 6);
    assert_eq!(later.item["revisions"]["priority"][0], 1003);
    assert_eq!(reconcile::join(&joined, &later), later);
}

#[test]
fn binding_a_number_cannot_revive_another_computers_deleted_words() {
    let mut old = base();
    let unbound = json!({"start":0,"end":2,"number":7});
    old.item["body"] = "#7".into();
    old.item["notes"] = json!([{"id":"a","number":1,"text":"#7","at":1,"by":{"user":true}}]);
    old.item["mentionIndex"] = json!({"body":[unbound],"notes":[[unbound]],"targets":[]});
    let mut edit = old.clone();
    edit.item["body"] = "Water".into();
    edit.item["notes"] = json!([]);
    edit.item["mentionIndex"] = base().item["mentionIndex"].clone();
    reconcile::record(&old.item, &mut edit.item, "a", 2);
    let mut bound = old.clone();
    let target = "wqi_77777777777777777777";
    bound.item["mentionIndex"]["body"][0]["item"] = target.into();
    bound.item["mentionIndex"]["notes"][0][0]["item"] = target.into();
    bound.item["mentionIndex"]["targets"] = json!([target]);
    reconcile::record(&old.item, &mut bound.item, "b", 3);
    let merged = reconcile::join(&bound, &edit);
    assert_eq!(merged.item["body"], "Water");
    assert_eq!(merged.item["notes"], json!([]));
    assert_eq!(merged.item["mentionIndex"], edit.item["mentionIndex"]);
    assert_eq!(
        reconcile::join(&old, &bound).item["mentionIndex"],
        bound.item["mentionIndex"]
    );
}

#[test]
fn slow_clock_appends_stay_in_full_history_and_comments() {
    let mut before = base();
    let event = |at| json!({"kind":"started","at":at,"by":{"user":true}});
    before.item["events"] = json!((1000..1050).map(event).collect::<Vec<_>>());
    before.item["updated"]["at"] = 1199.into();
    before.item["notes"] = json!(
        (1..=200)
            .map(|n| json!({"id":format!("n{n}"),"number":n,"at":999+n,"text":"Old","by":{"user":true}}))
            .collect::<Vec<_>>()
    );
    let mut after = before.clone();
    let events = after.item["events"].as_array_mut().unwrap();
    events.remove(0);
    events.push(event(500));
    crate::queue::items::append_note(&mut after.item, json!({"at":500,"by":{"user":true},"text":"New"}));
    reconcile::record(&before.item, &mut after.item, "a", 500);
    let merged = reconcile::join(&before, &after);
    assert_eq!(merged.item["notes"][199]["text"], "New");
    assert_eq!(merged.item["events"][49], event(500));
    assert_eq!(reconcile::join(&merged, &before), merged);
}

#[test]
fn a_later_beta_edit_of_a_different_field_does_not_redate_the_title() {
    let mut stamped = base();
    stamped.item["title"] = "First".into();
    reconcile::record(&base().item, &mut stamped.item, "main", 2);
    let mut beta = stamped.clone();
    beta.item["title"] = "Second".into();
    beta.item["priority"] = "high".into();
    beta.item["updated"]["at"] = 9.into();
    beta.item["events"] = json!([
        {"kind":"edited","at":3,"by":{"user":true},"fields":["title"]},
        {"kind":"edited","at":9,"by":{"user":true},"fields":["priority"]}]);
    let mut later = stamped.clone();
    later.item["title"] = "Third".into();
    reconcile::record(&stamped.item, &mut later.item, "main", 6);
    let kept = reconcile::join(&beta, &later);
    assert_eq!(kept.item["title"], "Third");
    assert!(kept.item["notes"].to_string().contains("Second"));
    assert_eq!(kept.item["priority"], "high");
}

#[test]
fn an_unstamped_title_does_not_inherit_a_beta_priority_edits_time() {
    let mut restored = base();
    let mut current = restored.clone();
    for (at, title) in [(2, "Y"), (3, "Z")] {
        let was = current.item.clone();
        current.item["title"] = title.into();
        current.item["updated"]["at"] = at.into();
        reconcile::record(&was, &mut current.item, "member", at);
    }
    restored.item["priority"] = "high".into();
    restored.item["events"] = json!([{"kind":"edited","by":{"user":true},"fields":["priority"],"at":9}]);
    restored.item["updated"]["at"] = 9.into();
    let kept = reconcile::join(&current, &restored);
    assert_eq!(kept.item["title"], "Z");
    assert_eq!(kept.item["priority"], "high");
    assert!(kept.item["notes"].to_string().contains("Sow"));
    assert_eq!(reconcile::join(&restored, &kept), kept);
    assert_eq!(reconcile::join(&kept, &current), kept);
}

#[test]
fn an_offline_choice_and_its_receipt_survive_an_unrelated_edit_and_resolution() {
    let mut earlier = base();
    let mut proposal = earlier.clone();
    let snapshot = json!({"revision":"first","fields":{"title":"Sow"},"deleted":false});
    earlier.item["offlineEdits"] = json!({"versions":[snapshot],"choices":[],"receipts":[],"additions":{}});
    proposal.item["offlineEdits"] = json!({
        "versions":[snapshot],
        "choices":[{"id":"decide","field":"title","base":"X","accepted":"Sow","proposed":"Plant seeds"}],
        "receipts":[{"digest":"once","decision":{"operation":"edit","status":"choice","revision":"first","choices":["decide"]}}],
        "additions":{"file":"attachment"}
    });
    let mut later = earlier.clone();
    later.item["priority"] = "high".into();
    later.item["updated"]["at"] = 10.into();
    reconcile::record(&earlier.item, &mut later.item, "lab", 10);
    let kept = reconcile::join(&proposal, &later);
    let edits = &kept.item["offlineEdits"];
    assert_eq!(edits["choices"][0]["proposed"], "Plant seeds");
    assert_eq!(edits["receipts"][0]["decision"]["operation"], "edit");
    assert_eq!(edits["additions"]["file"], "attachment");
    assert_eq!(kept, reconcile::join(&later, &proposal));
    assert_eq!(kept, reconcile::join(&kept, &proposal));
    assert_eq!(kept, reconcile::join(&later, &kept));
    let mut resolved = kept.clone();
    resolved.item["offlineEdits"]["choices"] = json!([]);
    resolved.item["offlineEdits"]["receipts"].as_array_mut().unwrap().push(
        json!({"digest":"twice","decision":{"operation":"resolve","status":"committed","revision":"first","choices":[]}}));
    reconcile::record(&kept.item, &mut resolved.item, "lab", 12);
    let after = reconcile::join(&kept, &resolved);
    assert_eq!(after.item["offlineEdits"]["choices"], json!([]));
    assert_eq!(after.item["offlineEdits"]["receipts"].as_array().unwrap().len(), 2);
}

#[test]
fn a_lost_deletion_reply_cannot_revive_a_row_delivered_by_whole_or_step() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    let mark = Mark { setup: "lab".into(), main: "restored".into(), term: 2, seq: 1, check: "first".into() };
    let id = base().id().unwrap().to_owned();
    store.put_fence(kuvo_store::work_queue::Fence::Deleted, &id, json!({"setup":"lab","id":id,"at":2})).unwrap();
    replace_marked(&store, mark.clone(), vec![base()]).unwrap();
    assert!(store.copy_items().unwrap().is_empty(), "whole copy resurrected it");
    replace_marked(&store, mark.clone(), vec![]).unwrap();
    let items = Arc::new(vec![Arc::new(store::Item::read(&base().owner, &base().item).unwrap())]);
    let diff = steps::between(&Arc::new(vec![]), &items, &Default::default(), "first", (2,1), (2,2)).unwrap();
    take_steps(&store, "lab", "restored", &[diff]).unwrap();
    assert!(store.copy_items().unwrap().is_empty(), "a step resurrected it");
    assert!(pending_merges(&store, "lab").unwrap().is_empty());
}

#[test]
fn promotion_preserves_the_local_observation_of_a_future_hold() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    let mark = Mark { setup: "lab".into(), main: "fast".into(), term: 1, seq: 1, check: "first".into() };
    let mut row = base();
    let future = kuvo_store::now_ms() + 3_600_000;
    row.item["sessions"] = json!([{"session":"ses_lab","since":1,"onIt":true,"held":future}]);
    replace_marked(&store, mark, vec![row]).unwrap();
    let seen = store.copy_items().unwrap()[0].hold_seen("ses_lab");
    assert!(seen > 0 && seen < future);
    take_over(&store, &next(), None).unwrap();
    let promoted = store.shared_items().unwrap();
    assert_eq!(promoted[0].hold_seen("ses_lab"), seen);
    let mut edited = own_rows(&store).unwrap();
    edited[0].item["priority"] = "high".into();
    put_own(&store, edited);
    assert_eq!(store.shared_items().unwrap()[0].hold_seen("ses_lab"), seen);
}

#[test]
fn a_beta_restore_survives_the_history_window_and_a_second_merge() {
    let mut trash = base();
    trash.item["removed"] = json!({"at":2,"by":{"user":true}});
    trash.item["updated"]["at"] = 2.into();
    let mut live = trash.clone();
    live.item.as_object_mut().unwrap().remove("removed");
    crate::queue::items::append_event(&mut live.item, json!({"at":3,"kind":"restored","by":{"user":true}}));
    for at in 4..54 {
        live.item["updated"]["at"] = at.into();
        live.item["title"] = format!("Sow {at}").into();
        crate::queue::items::append_event(&mut live.item,
            json!({"at":at,"kind":"edited","fields":["title"],"by":{"user":true}}));
    }
    assert_eq!(live.item["events"].as_array().unwrap().len(), 50);
    assert!(!live.item["events"].to_string().contains("restored"));
    let mut kept = reconcile::join(&trash, &live);
    assert!(kept.item["removed"].is_null(), "a restore expired with its event");
    assert_eq!(kept.item["title"], "Sow 53");
    assert!(kept.item["revisions"]["removed"].is_array(), "the decision must travel");
    kept.item["events"] = json!([]);
    assert!(reconcile::join(&kept, &trash).item["removed"].is_null());
    let mut again = kept.clone();
    again.item["removed"] = json!({"at":60,"by":{"user":true}});
    again.item["updated"]["at"] = 60.into();
    reconcile::record(&kept.item, &mut again.item, "new-main", 60);
    assert_eq!(reconcile::join(&again, &kept).item["removed"]["at"], 60);
    assert_eq!(reconcile::join(&base(), &trash).item["removed"]["at"], 2);
}

#[test]
fn a_filtered_copy_never_claims_the_senders_check_even_after_restart() {
    for route in ["whole", "steps", "apply", "step_down"] {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let mark = Mark { setup: "lab".into(), main: "remote".into(), term: 2, seq: 1, check: "first".into() };
        let row = base();
        let id = row.id().unwrap().to_owned();
        store.put_fence(kuvo_store::work_queue::Fence::Deleted, &id, json!({"setup":"lab","id":id,"at":2})).unwrap();
        let mut incoming = mark.clone();
        match route {
            "whole" => replace_marked(&store, mark, vec![row]).unwrap(),
            "steps" => {
                replace_marked(&store, mark, vec![]).unwrap();
                let items = Arc::new(vec![Arc::new(store::Item::read(&row.owner, &row.item).unwrap())]);
                let diff = steps::between(&Arc::new(vec![]), &items, &Default::default(), "first", (2,1), (2,2)).unwrap();
                incoming.seq = 2;
                incoming.check = diff.check.clone();
                assert_eq!(take_steps(&store, "lab", "remote", &[diff]).unwrap(), Took::In);
            }
            "apply" => apply_marked(&store, mark, vec![row], &[]).unwrap(),
            _ => {
                put_own(&store, vec![row]);
                write_main(&store, &MainMark { setup:"lab".into(), term:2, seq:1, ready:true, check:"first".into() }).unwrap();
                incoming.check = checked_main(&store).unwrap().unwrap().check;
                step_down(&store, "lab".into(), "remote".into(), mark.position()).unwrap();
            }
        }
        drop(store);
        let reopened = Store::new(home.path());
        let held = reopened.copy_items().unwrap();
        assert!(held.is_empty());
        let actual = copy_check(&reopened, "lab").unwrap();
        assert_ne!(actual, incoming.check, "{route} saved a check for a withheld row");
        assert_eq!(actual, steps::check_of(&held, incoming.position()), "{route}");
        assert!(!stands(&reopened, "lab", "remote", &incoming.check).unwrap());
        assert!(changes_since(&reopened, "lab", &incoming.check).unwrap().is_none());
    }
}

#[test]
fn retiring_an_already_copied_row_invalidates_its_check() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    let mark = Mark { setup: "lab".into(), main: "remote".into(), term: 2, seq: 1, check: "was-live".into() };
    replace_marked(&store, mark.clone(), vec![base()]).unwrap();
    let id = base().id().unwrap().to_owned();
    store.change(|| {
        crate::queue::copies::deletions::remember(&store, "lab", &id, 2)?;
        store.adopt(Place::Copy, vec![], vec![id])
    }).unwrap();
    assert_eq!(copy_check(&store, "lab").unwrap(), steps::check_of(&store.copy_items().unwrap(), mark.position()));
}

/// Fifty changes of something else, after which an item's history no longer reaches back.
fn go_on(row: &mut Row, from: i64) {
    for at in from..from + 50 {
        row.item["priority"] = if at % 2 == 0 { "low" } else { "high" }.into();
        row.item["updated"]["at"] = at.into();
        crate::queue::items::append_event(&mut row.item,
            json!({"at":at,"kind":"edited","fields":["priority"],"by":{"user":true}}));
    }
}

fn edited(row: &mut Row, key: &str, value: Value, at: i64) {
    if value.is_null() {
        row.item.as_object_mut().unwrap().remove(key);
    } else {
        row.item[key] = value;
    }
    row.item["updated"]["at"] = at.into();
    crate::queue::items::append_event(&mut row.item, json!({"at":at,"kind":"edited","fields":[key],"by":{"user":true}}));
}

fn both_ways(a: &Row, b: &Row) -> Row {
    let kept = reconcile::join(a, b);
    assert_eq!(kept, reconcile::join(b, a), "it depends on who asks");
    assert_eq!(kept, reconcile::join(&kept, a), "the first copy again changes it");
    assert_eq!(kept, reconcile::join(&kept, b), "the second copy again changes it");
    kept
}

#[test]
fn a_link_set_on_beta_after_the_backup_outlives_an_edit_of_the_restored_main() {
    // A link is kept in the item with the lower ID, and its history in the one it was set on.
    for set_on in [0, 1] {
        let mut a = base();
        a.item["number"] = 1.into();
        let mut b = row("usr_you", "b", 1, "Reap");
        b.item["number"] = 2.into();
        let backup = [a, b];
        let ids = backup.each_ref().map(|row| row.id().unwrap().to_owned());
        let mut member = backup.clone();
        member[0].item["relations"] = json!([{"item":ids[1],"kind":"blocks"}]);
        let link = |at: i64, kind: &str| json!({"at":at,"by":{"user":true},"kind":kind,"item":ids[1 - set_on],"relation":"blocks"});
        crate::queue::items::append_event(&mut member[set_on].item, link(50, "related"));
        let mut main = backup.clone();
        edited(&mut main[0], "title", "Changed on the restored main".into(), 200);
        edited(&mut main[1], "title", "This one too".into(), 200);

        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        put_own(&store, main.to_vec());
        let back = newer_than(member.to_vec(), &own_rows(&store).unwrap());
        merge_own(&store, back).unwrap();
        let kept = own_rows(&store).unwrap();
        assert_eq!(kept[0].item["relations"][0]["item"], ids[1], "set on {set_on}");
        assert_eq!(kept[0].item["title"], "Changed on the restored main");

        // Taken off again on beta, it doesn't come back from the backup.
        let mut unlinked = member.clone();
        unlinked[0].item.as_object_mut().unwrap().remove("relations");
        crate::queue::items::append_event(&mut unlinked[set_on].item, link(60, "unrelated"));
        let mut linked = member.clone();
        edited(&mut linked[0], "title", "Later".into(), 200);
        for (mine, theirs) in [(&unlinked, &linked), (&linked, &unlinked)] {
            let merged = merged_rows(mine.to_vec(), theirs.to_vec());
            assert!(merged[0].item["relations"].is_null(), "set on {set_on}");
            assert!(merged[0].item["notes"].to_string().contains("blocks #2"), "nobody can read what it was linked to");
        }
    }
}

#[test]
fn an_item_handed_on_after_the_backup_stays_in_its_new_queue() {
    let backup = base();
    let mut handed = backup.clone();
    handed.owner = "ses_other".into();
    handed.item["owner"] = "ses_other".into();
    handed.item["updated"]["at"] = 50.into();
    crate::queue::items::moving::note_hand(&mut handed.item, "usr_you", "ses_other", &json!({"user":true}), 50);
    let mut main = backup.clone();
    edited(&mut main, "title", "Changed on the restored main".into(), 200);
    let kept = both_ways(&handed, &main);
    assert_eq!((kept.owner.as_str(), &kept.item["owner"]), ("ses_other", &json!("ses_other")));
    assert_eq!(kept.item["handedBy"], "usr_you");
    assert_eq!(kept.item["title"], "Changed on the restored main");
    // Handed to someone else since: the later queue, and the other one can be read.
    let mut again = backup.clone();
    again.owner = "ses_third".into();
    again.item["owner"] = "ses_third".into();
    again.item["updated"]["at"] = 90.into();
    crate::queue::items::moving::note_hand(&mut again.item, "usr_you", "ses_third", &json!({"user":true}), 90);
    let kept = both_ways(&handed, &again);
    assert_eq!(kept.owner, "ses_third");
    assert!(kept.item["notes"].to_string().contains("ses_other"));
}

#[test]
fn an_edit_followed_by_fifty_others_on_beta_outlives_the_backup() {
    for (key, old, new) in [
        ("body", json!("Water it"), json!("Water it twice")),
        ("title", json!("Sow"), json!("Sow early")),
        ("due", json!("2026-01-01"), json!("2027-01-01")),
        ("due", json!("2026-01-01"), Value::Null),
        ("labels", json!(["lbl_a"]), json!(["lbl_b"])),
        ("assignee", json!({"kind":"bot","id":"bot_a","name":"A"}), json!({"kind":"bot","id":"bot_b","name":"B"})),
    ] {
        // The backup has its own, older edit in its history. The copy has lost both.
        let mut backup = base();
        edited(&mut backup, key, old.clone(), 5);
        let mut copy = backup.clone();
        edited(&mut copy, key, new.clone(), 20);
        go_on(&mut copy, 51);
        assert!(!copy.item["events"].to_string().contains(&format!("\"{key}\"")));
        assert_eq!(both_ways(&backup, &copy).item[key], new, "{key}");
        // Also where the restored main changed something else before it heard of the copy.
        let mut main = backup.clone();
        edited(&mut main, "number", json!(9), 200);
        let kept = both_ways(&main, &copy);
        assert_eq!(kept.item[key], new, "{key} after a later edit of the main");
        let readable = old.as_str().map_or_else(|| old.to_string(), str::to_owned);
        let found = kept.item["notes"].as_array().is_some_and(|notes| notes.iter().any(|note| {
            let text = note["text"].as_str().unwrap();
            text.contains(&readable) || text.ends_with("\n\na") || text.ends_with("\n\nA") }));
        assert!(found, "{key}: {}", kept.item["notes"]);
        // An edit the restored main made since is later than all of them.
        let mut later = backup.clone();
        let mine = if key == "due" { json!("2028-01-01") } else if old.is_string() { json!("Mine") } else { old.clone() };
        edited(&mut later, key, mine.clone(), 200);
        assert_eq!(both_ways(&later, &copy).item[key], mine, "{key} edited later on the main");
    }
}

#[test]
fn where_nothing_says_when_a_field_changed_the_row_changed_later_wins() {
    // (Many values: with chance as the judge, some of them come out wrong.)
    for n in 0..16 {
        let mut old = base();
        old.item["due"] = json!(format!("2026-01-{:02}", n + 1));
        old.item["updated"]["at"] = 7.into();
        let mut new = base();
        new.item["due"] = json!(format!("2027-02-{:02}", n + 1));
        new.item["updated"]["at"] = 9.into();
        let kept = both_ways(&old, &new);
        assert_eq!(kept.item["due"], new.item["due"]);
        assert!(kept.item["notes"].to_string().contains(old.item["due"].as_str().unwrap()));
    }
    // And where the rows have the same date too, the main's does, whatever the IDs and the words are.
    for n in 0..16 {
        let mut main = base();
        main.item["id"] = json!(format!("wqi_{n:020}"));
        let mut copy = main.clone();
        copy.item["title"] = "Never on the main".into();
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        put_own(&store, vec![main.clone()]);
        let back = newer_than(vec![copy], std::slice::from_ref(&main));
        merge_own(&store, back.clone()).unwrap();
        let kept = own_rows(&store).unwrap().remove(0);
        assert_eq!(kept.item["title"], "Sow");
        assert!(kept.item["notes"].to_string().contains("Never on the main"));
        assert!(newer_than(back, &[kept]).is_empty());
    }
    // No history ever tells of progress, however full it is.
    let mut copy = base();
    copy.item["progress"] = json!({"value":0.9});
    go_on(&mut copy, 51);
    let mut main = base();
    main.item["progress"] = json!({"value":0.1});
    edited(&mut main, "number", json!(9), 200);
    let kept = both_ways(&main, &copy);
    assert_eq!(kept.item["progress"]["value"], 0.1);
    assert!(kept.item["notes"].to_string().contains("90%"));
}

#[test]
fn what_loses_to_an_empty_field_can_still_be_read() {
    let mut a = base();
    edited(&mut a, "due", json!("2026-05-05"), 5);
    let mut cleared = base();
    edited(&mut cleared, "due", Value::Null, 9);
    let kept = both_ways(&a, &cleared);
    assert!(kept.item["due"].is_null());
    assert!(kept.item["notes"].to_string().contains("2026-05-05"));
}

#[test]
fn moving_an_item_within_its_status_does_not_undo_a_status_chosen_elsewhere() {
    let mut done = base();
    done.item["status"] = "done".into();
    done.item["doneAt"] = 50.into();
    done.item["updated"]["at"] = 50.into();
    crate::queue::items::append_event(&mut done.item, json!({"at":50,"kind":"done","by":{"user":true}}));
    let mut dragged = base();
    dragged.item["order"] = 4.into();
    dragged.item["updated"]["at"] = 200.into();
    crate::queue::items::append_event(&mut dragged.item, json!({"at":200,"kind":"moved","from":"todo","to":"todo","by":{"user":true}}));
    let kept = both_ways(&done, &dragged);
    assert_eq!((&kept.item["status"], &kept.item["doneAt"]), (&json!("done"), &json!(50)));
}

#[test]
fn an_older_copy_that_went_on_has_no_conflict_and_nothing_to_send_back() {
    let mut old = base();
    edited(&mut old, "title", "Sow".into(), 5);
    let mut now = old.clone();
    edited(&mut now, "title", "Sow early".into(), 8);
    edited(&mut now, "title", "Sow late".into(), 9);
    edited(&mut now, "due", json!("2026-05-05"), 10);
    assert_eq!(both_ways(&old, &now), now, "an ordinary edit was called a conflict");
    assert!(newer_than(vec![old], &[now]).is_empty());
}

#[test]
fn a_deletion_on_beta_stands_against_edits_of_a_copy_that_was_never_deleted() {
    let mut deleted = base();
    deleted.item["removed"] = json!({"at":50,"by":{"user":true}});
    deleted.item["updated"]["at"] = 50.into();
    crate::queue::items::append_event(&mut deleted.item, json!({"at":50,"kind":"deleted","by":{"user":true}}));
    let mut live = base();
    edited(&mut live, "title", "Changed on the restored main".into(), 200);
    let kept = both_ways(&deleted, &live);
    assert_eq!(kept.item["removed"]["at"], 50, "an edit counted as bringing it back");
    // Brought back later, it's there. Deleted once more after that, it's gone.
    let mut restored = deleted.clone();
    restored.item.as_object_mut().unwrap().remove("removed");
    restored.item["updated"]["at"] = 60.into();
    crate::queue::items::append_event(&mut restored.item, json!({"at":60,"kind":"restored","by":{"user":true}}));
    let kept = both_ways(&deleted, &restored);
    assert!(kept.item["removed"].is_null());
    let mut again = deleted.clone();
    again.item["removed"]["at"] = 70.into();
    again.item["updated"]["at"] = 70.into();
    crate::queue::items::append_event(&mut again.item, json!({"at":70,"kind":"deleted","by":{"user":true}}));
    assert_eq!(both_ways(&restored, &again).item["removed"]["at"], 70);
}

#[test]
fn quick_stops_and_starts_leave_nothing_behind_once_history_moves_on() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    put_own(&store, vec![base()]);
    let mut size = Vec::new();
    for n in 0..200_i64 {
        let at = 1_000 + n * 10;
        for (after, kind) in [(0, "started"), (1, "stopped"), (2, "started"), (3, "linked")] {
            let mut now = own_rows(&store).unwrap().remove(0);
            crate::queue::items::append_event(&mut now.item, json!({"at":at + after,"kind":kind,"by":{"session":"ses_one"}}));
            put_own(&store, vec![now]);
        }
        let kept = own_rows(&store).unwrap().remove(0);
        size.push(kept.item["revisions"].as_object().map_or(0, |all| all.keys().filter(|key| key.starts_with("e:")).count()));
    }
    assert!(size[199] <= 50 && size[199] == size[120], "{size:?}");
    // A line taken out while it still counts stays out, and a computer that kept an old mark says nothing.
    let kept = own_rows(&store).unwrap().remove(0);
    let mut before = kept.clone();
    before.item["revisions"]["e:gone"] = json!([1_001, "a", "gone", "null"]);
    assert_eq!(reconcile::join(&before, &kept), kept);
    assert!(newer_than(vec![before], &[kept]).is_empty());
}

#[test]
fn a_deletion_from_another_setup_neither_hides_an_item_nor_stops_a_new_one() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    let id = base().id().unwrap().to_owned();
    store.put_fence(kuvo_store::work_queue::Fence::Deleted, &id, json!({"setup":"before","id":id,"at":2})).unwrap();
    let mark = Mark { setup: "lab".into(), main: "main".into(), term: 2, seq: 1, check: "first".into() };
    replace_marked(&store, mark, vec![base()]).unwrap();
    assert_eq!(store.copy_items().unwrap().len(), 1, "another setup's deletion hid it");
    assert_eq!(copy_check(&store, "lab").unwrap(), "first", "and it would be sent again and again");
    crate::queue::copies::deletions::remember(&store, "lab", &id, 9).unwrap();
    assert_eq!(store.deleted("lab").unwrap(), [(id, 9)], "this setup's own deletion is never told");
}

/// The main changes an item and goes away unheard. The next one changes it too, and the first comes
/// back: `stamped` where each saves its changes as this version does, else as beta 104 does.
fn two_mains(stamped: bool) {
    let note = |id: &str, at: i64, text: &str| json!({"id":id,"at":at,"by":{"user":true},"text":text});
    let noted = |row: &mut Row, id: &str, at: i64, text: &str| {
        let number = row.item["noteSequence"].as_u64().unwrap_or_default() + 1;
        let mut added = note(id, at, text);
        added["number"] = number.into();
        let notes = row.item.as_object_mut().unwrap().entry("notes").or_insert(json!([]));
        notes.as_array_mut().unwrap().push(added);
        row.item["noteSequence"] = number.into();
        row.item["mentionIndex"]["notes"].as_array_mut().unwrap().push(json!([]));
        row.item["updated"]["at"] = at.into();
    };
    let mut start = base();
    noted(&mut start, "gone", 3, "Taken off by the first");
    noted(&mut start, "stays", 4, "Stays");
    let change = |was: &Row, computer: &str, at: i64, change: &dyn Fn(&mut Row)| {
        let mut now = was.clone();
        change(&mut now);
        if stamped { reconcile::record(&was.item, &mut now.item, computer, at); }
        now
    };
    let studio = change(&start, "studio", 100, &|row| {
        noted(row, "studio", 100, "Said on the first");
        row.item["notes"].as_array_mut().unwrap().retain(|note| note["id"] != "gone");
        row.item["mentionIndex"]["notes"].as_array_mut().unwrap().pop();
        crate::queue::items::append_event(&mut row.item, json!({"at":101,"kind":"note-deleted","noteId":"gone","by":{"user":true}}));
        edited(row, "due", json!("2027-01-01"), 102);
        edited(row, "body", json!("As the first has it"), 103);
    });
    let lab = change(&start, "lab", 200, &|row| {
        noted(row, "lab", 200, "Said on the second");
        edited(row, "title", json!("Titled on the second"), 201);
        edited(row, "body", json!("As the second has it"), 202);
    });

    let home = tempfile::tempdir().unwrap();
    let (first, second) = (Store::new(&home.path().join("studio")), Store::new(&home.path().join("lab")));
    let first_mark = MainMark { term: 1, seq: 7, ..next() };
    store_as_main(&first, &first_mark, &studio);
    store_as_main(&second, &MainMark { seq: 9, ..next() }, &lab);
    // It hears who the main is now, takes its queue, and gives back what only it has.
    step_down(&first, "lab".into(), "lab".into(), first_mark.position()).unwrap();
    let whole = |second: &Store| (Mark { setup: "lab".into(), main: "lab".into(), term: 2, seq: 9, check: read_main(second).unwrap().check }, own_rows(second).unwrap());
    let (mark, rows) = whole(&second);
    replace_marked(&first, mark, rows).unwrap();
    let back = merges_for_main(&first, "lab").unwrap();
    assert_eq!(back.len(), 1, "it has nothing to give back");
    merge_own(&second, back).unwrap();
    let kept = own_rows(&second).unwrap().remove(0);
    let texts: Vec<_> = kept.item["notes"].as_array().unwrap().iter().map(|note| note["text"].as_str().unwrap()).collect();
    for said in ["Stays", "Said on the first", "Said on the second"] {
        assert_eq!(texts.iter().filter(|text| **text == said).count(), 1, "{said}: {texts:?}");
    }
    assert!(!texts.contains(&"Taken off by the first"), "it came back: {texts:?}");
    assert_eq!((&kept.item["title"], &kept.item["due"], &kept.item["body"]),
        (&json!("Titled on the second"), &json!("2027-01-01"), &json!("As the second has it")));
    assert_eq!(texts.iter().filter(|text| text.contains("As the first has it")).count(), 1, "{texts:?}");
    // (Without stamps nobody knows for sure that the title was as it is on the first since long ago.)
    assert_eq!(texts.len(), if stamped { 4 } else { 5 }, "{texts:?}");
    // The first has the same then, with nothing left to give.
    let (mark, rows) = whole(&second);
    replace_marked(&first, mark, rows).unwrap();
    assert_eq!(copy_rows(&first).unwrap()[0].item, kept.item);
    if let Some(left) = merges_for_main(&first, "lab").unwrap().first() {
        assert_eq!(reconcile::join(&kept, left).item, kept.item, "stamped: {stamped}");
        panic!("it stays to be given");
    }
}

fn store_as_main(store: &Store, mark: &MainMark, row: &Row) {
    store.adopt(Place::Own, vec![row.clone()], Vec::new()).unwrap();
    write_main(store, mark).unwrap();
}

#[test]
fn what_two_mains_each_changed_in_the_same_item_is_kept_from_both() {
    two_mains(true);
    two_mains(false);
}

fn with_files(from: &Row, files: Value, computer: &str, at: i64) -> Row {
    let mut to = from.clone();
    to.item["files"] = files;
    to.item["updated"]["at"] = at.into();
    reconcile::record(&from.item, &mut to.item, computer, at);
    to
}

/// Whichever computer brings them together, and however often any of them comes again.
fn joined_for_good(one: &Row, two: &Row, older: &[&Row]) -> Row {
    let both = reconcile::join(one, two);
    assert_eq!(reconcile::join(two, one).item, both.item);
    for old in [one, two].iter().chain(older) {
        assert_eq!(reconcile::join(&both, old).item, both.item);
        assert_eq!(reconcile::join(old, &both).item, both.item);
    }
    both
}

/// Two mains in turn each took a file of the same name, and then one changed something else.
#[test]
fn files_attached_on_both_sides_of_a_fork_all_stay() {
    let file = |name: &str, digest: &str, at: i64| json!({"name":name,"size":4,"sha256":digest,"type":"text/plain","at":at});
    let common = with_files(&base(), json!([file("notes.txt", "common", 2)]), "first", 2);
    let first = with_files(&common, json!([file("notes.txt", "common", 2), file("spec.txt", "theirs", 6)]), "first", 6);
    let mut second = with_files(&common, json!([file("notes.txt", "common", 2), file("spec.txt", "ours", 5)]), "second", 5);
    let before = second.item.clone();
    second.item["priority"] = "high".into();
    second.item["updated"]["at"] = 7.into();
    reconcile::record(&before, &mut second.item, "second", 7);

    let both = joined_for_good(&first, &second, &[&common]);
    assert_eq!(both.item["files"], json!([file("notes.txt", "common", 2), file("spec.txt", "theirs", 6), file("spec 2.txt", "ours", 5)]));
    assert_eq!(both.item["priority"], "high");
    assert!(both.item["notes"].as_array().is_none_or(Vec::is_empty), "nothing was lost, so nothing is said: {}", both.item);
    // One taken off after that stays off.
    let fewer = with_files(&both, json!([file("notes.txt", "common", 2), file("spec 2.txt", "ours", 5)]), "second", 9);
    assert_eq!(joined_for_good(&both, &fewer, &[&first, &second, &common]).item["files"], fewer.item["files"]);
}

/// A copy that was only behind, or attached something else meanwhile, doesn't bring back a file
/// that was taken off the item: its bytes are gone.
#[test]
fn a_file_taken_off_an_item_stays_off() {
    let file = |name: &str, at: i64| json!({"name":name,"size":4,"sha256":name,"type":"text/plain","at":at});
    let old = with_files(&base(), json!([file("a.txt", 2)]), "main", 2);
    let more = with_files(&old, json!([file("a.txt", 2), file("b.txt", 3)]), "main", 3);
    let main = with_files(&more, json!([file("b.txt", 3)]), "main", 4);
    assert_eq!(joined_for_good(&main, &old, &[&more]).item["files"], json!([file("b.txt", 3)]));
    let member = with_files(&old, json!([file("a.txt", 2), file("c.txt", 9)]), "member", 9);
    let both = joined_for_good(&main, &member, &[&old, &more]);
    assert_eq!(both.item["files"], json!([file("c.txt", 9), file("b.txt", 3)]));
}

/// The same after a third copy took off what the merge of two others still had.
#[test]
fn files_taken_off_stay_off_whatever_the_order_of_three_copies() {
    let file = |name: &str, at: i64| json!({"name":name,"size":4,"sha256":name,"type":"text/plain","at":at});
    let common = with_files(&base(), json!([file("x.txt", 2)]), "main", 2);
    let more = with_files(&common, json!([file("x.txt", 2), file("a.txt", 5)]), "lab", 5);
    let cleared = with_files(&more, json!([]), "spare", 15);
    let other = with_files(&common, json!([]), "main", 20);
    let first = reconcile::join(&reconcile::join(&other, &more), &cleared);
    let second = reconcile::join(&other, &reconcile::join(&more, &cleared));
    assert_eq!((&first.item["files"], &second.item["files"]), (&json!([]), &json!([])));
    assert_eq!(reconcile::join(&first, &second).item["files"], json!([]));
}

/// An agent can attach two files with the same bytes at once.
#[test]
fn two_files_with_the_same_bytes_both_stay() {
    let file = |name: &str, digest: &str, at: i64| json!({"name":name,"size":4,"sha256":digest,"type":"text/plain","at":at});
    let twins = with_files(&base(), json!([file("a.txt", "same", 9), file("b.txt", "same", 9)]), "main", 9);
    let other = with_files(&base(), json!([file("c.txt", "other", 4)]), "member", 4);
    assert_eq!(joined_for_good(&twins, &other, &[]).item["files"],
        json!([file("a.txt", "same", 9), file("b.txt", "same", 9), file("c.txt", "other", 4)]));
}

/// An item whose picture is replaced again and again remembers the last ones taken off.
#[test]
fn an_item_remembers_only_so_many_files_taken_off_it() {
    let file = |at: i64| json!([{"name":"screen.png","size":4,"sha256":"digest","type":"image/png","at":at}]);
    let mut item = with_files(&base(), file(2), "main", 2);
    for at in 3..=300 { item = with_files(&item, file(at), "main", at); }
    let gone = |row: &Row| row.item["revisions"].as_object().unwrap().keys().filter(|key| key.starts_with("f:")).count();
    assert_eq!(gone(&item), 200);
    let behind = with_files(&with_files(&base(), file(2), "main", 2), json!([]), "member", 400);
    assert_eq!(gone(&joined_for_good(&item, &behind, &[])), 200);
}

/// A file from before files had a digest gets another name once, and is still found by its own.
#[test]
fn a_file_without_a_digest_is_renamed_once() {
    let old = json!({"name":"spec.txt","size":4,"type":"text/plain","at":1});
    let new = json!({"name":"spec.txt","size":7,"sha256":"new","type":"text/plain","at":5});
    let other = json!({"name":"b.png","size":7,"sha256":"other","type":"image/png","at":4});
    let mut common = base();
    common.item["files"] = json!([]);
    // Each side had something of its own, one of them the old file.
    let first = with_files(&common, json!([new]), "first", 5);
    let second = with_files(&common, json!([old, other]), "second", 4);
    let both = joined_for_good(&first, &second, &[]);
    let renamed = json!({"name":"spec 2.txt","named":"spec.txt","size":4,"type":"text/plain","at":1});
    assert_eq!(both.item["files"], json!([new, renamed, other]));
    let without = with_files(&both, json!([new, other]), "first", 9);
    assert_eq!(joined_for_good(&without, &second, &[&both]).item["files"], json!([new, other]));
}
