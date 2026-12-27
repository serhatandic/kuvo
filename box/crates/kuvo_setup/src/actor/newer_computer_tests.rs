//! A setup whose main runs a later release that shares more than this one writes.
use super::{marketplace_replication_tests::pair, *};
use crate::{SetupRuntime, auto_archive, edits, model::{Entry, Link}};

const KIND: SharedKind = SharedKind::VaultList;

fn entry(value: Value) -> Entry {
    Entry { sequence: 1, value, offline_edits: None }
}

/// As a main that writes up to what this release reads would sign it.
fn replica(link: &Link, seed: &[u8; 32]) -> Document {
    let position = &link.setup().unwrap().position;
    let mut shared = link.shared.clone();
    shared.retain(|kind, _| kind.published());
    let body = json!({"id": position.id, "epoch": position.epoch, "replica": shared});
    let signed = documents::sign_up_to(
        seed, Kind::SetupShared, position.epoch, object(body), documents::READ_BYTES,
    ).unwrap();
    documents::verify(signed).unwrap()
}

#[tokio::test]
async fn a_member_takes_more_than_it_writes_and_can_lead_with_it() {
    let root = tempfile::tempdir().unwrap();
    let (mut main, member) = pair(root.path()).await;
    let large = json!({"items": "x".repeat(600 * 1024)});
    main.link.shared.insert(KIND, entry(large.clone()));
    let signer = main.identity.as_ref().unwrap();
    let doc = replica(&main.link, &signer.seed);
    assert!(doc.envelope.d.len() * 3 / 4 > documents::MAX_BYTES);

    let (mut member, task) = member.owner(None).unwrap();
    let mut parts = documents::Parts::default();
    let mut whole = None;
    for part in documents::split(&doc.envelope).unwrap() {
        whole = parts.receive(signer.key, part).unwrap();
    }
    member.take_from_main(whole.unwrap()).await.unwrap();
    drop(member);
    task.abort();

    // It's all there after a restart, and in the checkpoint this computer signs to take over.
    let mut member = SetupRuntime::prepare(&root.path().join("member"), "Desk".into(), false, None)
        .await
        .unwrap();
    assert_eq!(member.link.value(KIND), Some(&large));
    let own = member.identity.as_ref().unwrap();
    let mut position = member.link.setup().unwrap().position.clone();
    position.epoch += 1;
    position.primary = own.public.clone();
    let tip = checkpoint::build(
        &member.files, own, position.clone(), Some(signer.public.clone()), 2, &member.link,
    ).unwrap();
    let cert = checkpoint::certificate(&tip).unwrap();
    let (shared, _) = checkpoint::resolve(&member.files, &tip, &cert).unwrap();
    assert_eq!(shared[&KIND].value, large);

    // As the main it still changes settings and tells the others.
    member.link.setup = Some(new_setup(position, own.sign.clone(), Role::Primary));
    member.link.put(own, SharedKind::SetupTimeZone, json!("Europe/Istanbul"), None, None).unwrap();
    let peer = signer.public.clone();
    let (member, task) = member.owner(None).unwrap();
    let host = member.host(&peer).unwrap();
    let sent = documents::verify(member.signed_replica(&host, None).unwrap()).unwrap();
    assert_eq!(sent.body["replica"]["setupTimeZone"]["value"], "Europe/Istanbul");
    task.abort();
}

/// A main that was put back signs the list again: its entry starts over, its number goes on.
#[tokio::test]
async fn a_list_signed_again_counts_by_its_number() {
    let root = tempfile::tempdir().unwrap();
    let (mut main, member) = pair(root.path()).await;
    let (mut member, task) = member.owner(None).unwrap();
    let mut link = member.link.clone();
    link.shared.insert(SharedKind::VaultList, Entry { sequence: 10, ..entry(json!({"at": [1, 10], "count": 0})) });
    member.commit(link).await.unwrap();
    let again = json!({"at": [2, 1], "count": 0});
    for value in [again.clone(), json!({"at": [1, 11], "count": 0})] {
        main.link.shared.insert(SharedKind::VaultList, entry(value));
        let doc = replica(&main.link, &main.identity.as_ref().unwrap().seed);
        member.take_from_main(doc).await.unwrap();
        assert_eq!(member.link.value(SharedKind::VaultList), Some(&again));
    }
    task.abort();
}

/// The Vault's list as the betas had it, still in the document of whoever was away since.
#[tokio::test]
async fn a_betas_vault_list_stops_no_join_or_restart_and_is_told_to_nobody() {
    let root = tempfile::tempdir().unwrap();
    let (main, member) = pair(root.path()).await;
    let signer = main.identity.as_ref().unwrap();
    let mut doc = replica(&main.link, &signer.seed).body;
    doc["replica"]["vaultCatalog"] = json!({"sequence": 1, "value": {"items": []}});
    doc["replica"]["setupTimeZone"] = json!({"sequence": 1, "value": "Europe/Istanbul"});
    let doc = documents::verify(documents::sign(&signer.seed, Kind::SetupShared, main.link.setup().unwrap().position.epoch, doc).unwrap()).unwrap();
    let (mut member, task) = member.owner(None).unwrap();
    member.take_from_main(doc).await.unwrap();
    assert_eq!(member.link.value(SharedKind::SetupTimeZone), Some(&json!("Europe/Istanbul")));
    assert!(member.link.shared.unknown.is_empty());
    drop(member);
    task.abort();

    // (So is one in this computer's own file.)
    let mut own = serde_json::to_value(&main.link).unwrap();
    own["shared"]["vaultCatalog"] = json!({"sequence": 1, "value": {"items": []}});
    let link: Link = serde_json::from_value(own).unwrap();
    assert_eq!(serde_json::to_value(&link).unwrap(), serde_json::to_value(&main.link).unwrap());
}

#[tokio::test]
async fn a_setup_of_todays_size_never_grows_past_what_released_computers_read() {
    let root = tempfile::tempdir().unwrap();
    let (mut main, _) = pair(root.path()).await;
    let own = main.identity.as_ref().unwrap();
    let mut put = |bytes: usize| {
        let mut next = main.link.clone();
        next.put(own, KIND, json!("x".repeat(bytes)), None, None)?;
        main.link = next;
        Ok::<_, Error>(())
    };
    put(160 * 1024).unwrap();
    assert!(matches!(put(180 * 1024), Err(Error::Capacity)));
    assert!(matches!(put(600 * 1024), Err(Error::Capacity)));
    put(165 * 1024).unwrap();
}

#[tokio::test]
async fn an_import_leaves_the_last_256_vault_outcomes_and_every_other_one() {
    let root = tempfile::tempdir().unwrap();
    let (main, _) = pair(root.path()).await;
    let (mut main, task) = main.owner(None).unwrap();
    let operation = |kind: &str, n: usize| format!("{kind}-{n:0>20}");
    let zone = operation("zone", 1);
    let mut link = main.link.clone();
    let own = main.own().unwrap();
    link.put(own, SharedKind::SetupTimeZone, json!("UTC"), None, Some(zone.clone())).unwrap();
    for n in 0..300 {
        link.put(own, KIND, json!(n), None, Some(operation("vault", n))).unwrap();
    }
    main.commit(link).await.unwrap();
    let kept = &main.link.shared_outcomes;
    assert_eq!(kept.values().filter_map(|o| o.known()).filter(|o| o.kind == KIND).count(), 256);
    assert!(kept.contains_key(&zone));
    assert!(!kept.contains_key(&operation("vault", 43)));
    assert!(kept.contains_key(&operation("vault", 44)));
    task.abort();
}

/// A main with `room` bytes left of what may be shared, and a member that turned `auto_archive::MERGED`
/// on offline: the main has changed `auto_archive::DAYS` since.
async fn nearly_full(root: &std::path::Path, room: usize) -> (Owner, Owner, edits::Outgoing) {
    let (main, member) = pair(root).await;
    let ((mut main, _), (mut member, _)) = (main.owner(None).unwrap(), member.owner(None).unwrap());
    main.lease.hold(&main.link);
    change(&mut main, json!({auto_archive::DAYS: 90})).await;
    let doc = replica(&main.link, &main.own().unwrap().seed);
    member.take_from_main(doc).await.unwrap();
    let offline = made(&member, json!({auto_archive::MERGED: true}));
    change(&mut main, json!({auto_archive::DAYS: 7})).await;
    let shared = serde_json::to_vec(&main.link.shared).unwrap().len();
    let mut link = main.link.clone();
    link.shared.insert(KIND, entry(json!("")));
    let empty = serde_json::to_vec(&link.shared).unwrap().len() - shared;
    link.shared.insert(KIND, entry(json!("x".repeat(documents::MAX_BYTES / 3 - shared - empty - room))));
    main.commit(link).await.unwrap();
    (main, member, offline)
}

fn made(on: &Owner, fields: Value) -> edits::Outgoing {
    let view = edits::view(&on.files, &on.link, DISPLAY, false).unwrap();
    let edit = edits::Edit::read(json!({
        "ref": DISPLAY, "operation": crate::choices::operation().unwrap(), "baseRevision": view["revision"], "fields": fields,
    })).unwrap();
    edits::Outgoing::stage(&on.files, &on.link, &on.own().unwrap().public, edit, edits::Submitter::Computer).unwrap()
}

async fn change(main: &mut Owner, fields: Value) {
    let mut edit = made(main, fields);
    main.deliver_edit(&mut edit).await.unwrap();
    assert_eq!(edit.receipt["status"], "committed", "{}", edit.receipt);
}

const DISPLAY: edits::Target = edits::Target { kind: SharedKind::SetupUsageDisplay };

/// How long chats stay, and whether merged ones go: as this computer has them.
fn stay(on: &Owner) -> [Value; 2] {
    let units = &on.link.value(DISPLAY.kind).unwrap()["units"];
    [auto_archive::DAYS, auto_archive::MERGED].map(|unit| units[unit]["value"].clone())
}

/// The revisions the main still knows of what the setting was.
fn earlier(link: &Link) -> Vec<String> {
    let versions = &link.shared[&DISPLAY.kind].offline_edits.as_ref().unwrap()["versions"];
    versions.as_array().unwrap().iter().map(|version| version["revision"].as_str().unwrap().to_owned()).collect()
}

/// What's shared is full: the change is made all the same, in the place of what the setting was before.
/// An edit made offline over one of those changes nothing, on any computer.
#[tokio::test]
async fn a_change_that_doesnt_fit_takes_the_place_of_the_oldest_earlier_versions() {
    let root = tempfile::tempdir().unwrap();
    let (mut main, mut member, mut offline) = nearly_full(root.path(), 40).await;
    let base = offline.queued_edit.as_ref().unwrap().edit.base_revision.clone();
    for days in [14, 30, 90, 14] {
        assert!(earlier(&main.link).len() < 8, "none goes for being one of too many");
        change(&mut main, json!({auto_archive::DAYS: days})).await;
        assert!(serde_json::to_vec(&main.link.shared).unwrap().len() <= documents::MAX_BYTES / 3);
    }
    assert!(!earlier(&main.link).contains(&base));

    let receipt = main.settle_edit(offline.queued_edit.as_ref().unwrap()).await.unwrap().unwrap();
    assert_eq!(receipt["status"], "refresh");
    offline.finish(&member.files, receipt).unwrap();
    let doc = replica(&main.link, &main.own().unwrap().seed);
    member.take_from_main(doc).await.unwrap();
    for on in [&main, &member] {
        assert_eq!(stay(on), [json!(14), Value::Null], "the main's, whole");
    }
    // Made again over what's there now, it counts.
    let again = made(&member, json!({auto_archive::DAYS: 30, auto_archive::MERGED: true}));
    let receipt = main.settle_edit(again.queued_edit.as_ref().unwrap()).await.unwrap().unwrap();
    assert_eq!(receipt["status"], "committed", "{receipt}");
    let doc = replica(&main.link, &main.own().unwrap().seed);
    member.take_from_main(doc).await.unwrap();
    for on in [&main, &member] {
        assert_eq!(stay(on), [json!(30), json!(true)], "the member's, whole");
    }
}

/// Another kind's change, like a computer that's added, finds room the same way.
#[tokio::test]
async fn any_change_finds_the_room_that_earlier_versions_take() {
    let root = tempfile::tempdir().unwrap();
    let (mut main, mut member, _) = nearly_full(root.path(), 40).await;
    let mut link = main.link.clone();
    let before = earlier(&link).len();
    link.put(main.own().unwrap(), SharedKind::SetupTimeZone, json!("x".repeat(60)), None, None).unwrap();
    assert!((1..before).contains(&earlier(&link).len()));
    // What's there now is as it was, and the next edit is made over the same revision on every computer.
    let revision = |link: &Link| edits::view(&main.files, link, DISPLAY, false).unwrap()["revision"].clone();
    assert_eq!(revision(&link), revision(&main.link));
    assert_eq!(link.value(DISPLAY.kind), main.link.value(DISPLAY.kind));
    main.commit(link).await.unwrap();
    let doc = replica(&main.link, &main.own().unwrap().seed);
    member.take_from_main(doc).await.unwrap();
    assert_eq!(earlier(&member.link), earlier(&main.link));
    assert_eq!(stay(&member), stay(&main));
}

/// Any number of edits wait for a main computer that's away, and go in the order they were made.
#[tokio::test]
async fn any_number_of_edits_wait_and_go_in_the_order_they_were_made() {
    let root = tempfile::tempdir().unwrap();
    let (main, _) = pair(root.path()).await;
    let (mut main, _) = main.owner(None).unwrap();
    main.lease.hold(&main.link);
    let made: Vec<_> = (0..230).map(|n| made(&main, json!({auto_archive::DAYS: ([7, 14, 30, 90][n % 4])})).receipt["operation"].clone()).collect();
    let waiting = |on: &Owner| edits::waiting(&on.files).unwrap().iter().map(|row| row.receipt["operation"].clone()).collect::<Vec<_>>();
    assert_eq!(waiting(&main), made);
    main.flush_edits().await.unwrap();
    assert_eq!(waiting(&main), made[50..], "some at once, the first ones first");
    // One the main never answers holds up no other.
    main.edits_told = edits::waiting(&main.files).unwrap()[0].turn();
    main.flush_edits().await.unwrap();
    assert_eq!(waiting(&main).len(), 130);
    assert_eq!(waiting(&main)[0], made[50]);
    for _ in 0..4 { main.flush_edits().await.unwrap(); }
    assert!(waiting(&main).is_empty());
}
