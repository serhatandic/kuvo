//! A setup whose main runs a later release that shares more than this one writes.
use super::{marketplace_replication_tests::pair, *};
use crate::{SetupRuntime, model::{Entry, Link}};

const KIND: SharedKind = SharedKind::VaultCatalog;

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

/// Once the Vault's list is beside the setup, the one in it goes on every computer, and a main that
/// was away as it moved doesn't bring it back.
#[tokio::test]
async fn the_vaults_list_moves_out_of_the_setup_on_every_computer_for_good() {
    let root = tempfile::tempdir().unwrap();
    let (mut main, member) = pair(root.path()).await;
    let (old, new) = (json!({"items": []}), json!({"at": [1, 1], "count": 0}));
    main.link.shared.insert(KIND, entry(old.clone()));
    let signer = main.identity.as_ref().unwrap();
    let before = replica(&main.link, &signer.seed);
    main.link.shared.remove(&KIND);
    main.link.shared.insert(SharedKind::VaultList, entry(new.clone()));
    let moved = replica(&main.link, &signer.seed);
    let (mut member, task) = member.owner(None).unwrap();
    member.take_from_main(before.clone()).await.unwrap();
    assert_eq!(member.link.value(KIND), Some(&old));
    for doc in [moved, before] {
        member.take_from_main(doc).await.unwrap();
        assert_eq!((member.link.value(KIND), member.link.value(SharedKind::VaultList)), (None, Some(&new)));
        // The Vault still gets the old one here, which it makes the new one from.
        let vault = member.handle.vault_setup().unwrap();
        assert_eq!((vault.value.as_deref(), vault.list.as_ref().map(|list| &*list.1)), (Some(&old), Some(&new)));
    }
    // One that was away leads, and moves the list again: its entry starts over, its number goes on.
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
