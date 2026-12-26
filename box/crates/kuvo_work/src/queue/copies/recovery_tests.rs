use super::*;

fn base() -> Row {
    let mut a = row("usr_you", "a", 1, "Sow");
    a.item["number"] = 3.into();
    a.item["mentionIndex"] = json!({"body":[],"notes":[],"targets":[]});
    a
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
    assert_eq!(items[1].notes.len(), 1);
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
