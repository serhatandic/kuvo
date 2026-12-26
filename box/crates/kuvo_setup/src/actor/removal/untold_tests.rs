use super::*;
use crate::SetupRuntime;
use crate::storage::Files;

fn key(n: u8) -> String {
    encode(&[n; 32])
}

fn short(n: u8) -> String {
    encode(&[n; 16])
}

/// Two copies of one list: as it was, and with what its main removed since. Computers 1 and 2 were in
/// it, and two phones.
async fn copies() -> (tempfile::TempDir, Link, Link) {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("box");
    SetupRuntime::prepare(&home, "Studio".into(), false, None).await.unwrap();
    let mut older: Link = Files::new(home).read("run/link.json").unwrap().unwrap();
    let mut roster = older.member_list().unwrap();
    for n in [1, 2] {
        roster.boxes.push(serde_json::from_value(json!({"key": key(n), "sign": key(n + 50), "address": short(n), "name": format!("Lab {n}"), "kind": "machine"})).unwrap());
    }
    roster.extra.insert("devices".into(), json!({"phones": [{"key": key(8), "pairing": "p8"}, {"key": key(9), "pairing": "p9"}], "removed": []}));
    let put = |link: &mut Link, roster: &Membership| link.shared.get_mut(&SharedKind::MembershipAndAccess).unwrap().value = json!(roster);
    put(&mut older, &roster);
    let mut later = older.clone();
    let peers = roster.boxes.split_off(1);
    for (n, peer) in (1..).zip(peers) {
        roster.left.push(peer.key.clone());
        let record = Removal { peer, operation: short(n), wipe: true, delivered: n == 2, extra: Default::default() };
        insert_removal(&mut roster, &record).unwrap();
    }
    roster.extra.insert("devices".into(), json!({"phones": [{"key": key(9), "pairing": "p9"}], "removed": [{"key": key(8), "pairing": "p8"}]}));
    put(&mut later, &roster);
    (root, older, later)
}

#[tokio::test]
async fn what_a_new_main_never_heard_was_removed_stays_out_until_its_list_says_so() {
    let (_root, older, later) = copies().await;
    let setup = older.setup().unwrap().position.id.clone();
    let mut next = older.clone();
    note(&later, &mut next, &key(9)).unwrap();
    assert_eq!(next.extra[FIELD], json!({
        "setup": setup,
        // (The second is erased already.)
        "computers": {(key(1)): {"operation": short(1), "wipe": true}, (key(2)): {"operation": short(2), "wipe": false}},
        "phones": [{"key": key(8), "pairing": "p8"}],
    }));
    assert!(computer(&next, &key(1)) && !computer(&next, &key(3)));
    let roster = next.member_list().unwrap();
    let phones = |link: &Link| link.grants(&roster, &key(3)).len();
    assert_eq!((phones(&older), phones(&next)), (0, 0), "not of a computer that isn't in it");
    let own = roster.boxes[0].key.clone();
    let phones = |link: &Link| link.grants(&roster, &own).into_keys().collect::<Vec<_>>();
    assert_eq!((phones(&older).len(), phones(&next)), (2, vec![[9; 32]]));

    // The one that was removed says nothing of itself.
    let mut itself = older.clone();
    note(&later, &mut itself, &key(1)).unwrap();
    assert_eq!(itself.extra[FIELD]["computers"].as_object().unwrap().keys().collect::<Vec<_>>(), [&key(2)]);

    // Another main after that one, which hasn't heard either: it goes on.
    let mut again = Link(older.0.clone());
    again.extra = next.extra.clone();
    note(&next, &mut again, &key(9)).unwrap();
    assert_eq!(again.extra[FIELD], next.extra[FIELD]);
    // One paired again since is another pairing, and one whose list has it all needs nothing.
    let paired = again.shared.get_mut(&SharedKind::MembershipAndAccess).unwrap();
    paired.value["devices"]["phones"][0]["pairing"] = json!("later");
    assert!(Untold::read(&again).unwrap().phones.is_empty() && !phone(&again, &setup, &key(8), "later"));
    let mut told = later.clone();
    told.extra = next.extra.clone();
    assert!(Untold::read(&told).is_none());
    note(&next, &mut told, &key(9)).unwrap();
    assert!(!told.extra.contains_key(FIELD));
    let mut same = later.clone();
    note(&older, &mut same, &key(9)).unwrap();
    assert!(!same.extra.contains_key(FIELD), "nothing was removed there");
}

/// The one that knows of it becomes the main before the other did it. That one's operation is known here,
/// from the main that removed it.
#[tokio::test]
async fn a_main_that_knows_what_was_removed_removes_it_itself() {
    let root = tempfile::tempdir().unwrap();
    let (main, member) = crate::actor::replication::marketplace_replication_tests::pair(root.path()).await;
    let (mut main, _) = main.owner(None).unwrap();
    main.lease.hold(&main.link);
    let gone = member.link.member_list().unwrap().boxes.into_iter().find(|peer| peer.key != main.own().unwrap().public).unwrap();
    let setup = main.link.setup().unwrap().position.clone();
    let mut next = main.link.clone();
    next.shared_outcomes.insert(short(1), serde_json::from_value(json!({
        "kind": "membershipAndAccess", "epoch": 1, "sequence": 1, "baseRevision": 0, "proposal": "x", "status": "committed",
    })).unwrap());
    next.extra.insert(FIELD.into(), json!({"setup": setup.id, "computers": {(&gone.key): {"operation": short(1), "wipe": true}}}));
    main.commit(next).await.unwrap();
    assert!(hosts(&main.link, &main.roster().unwrap(), &setup.primary).is_empty() && main.host(&gone.key).is_none());
    main.tell_untold().await.unwrap();
    let roster = main.roster().unwrap();
    assert!(roster.boxes.iter().all(|peer| peer.key != gone.key) && roster.left.contains(&gone.key));
    assert!(removal_for(&roster, &gone.key).unwrap().asks_erase());
    assert_eq!((main.tell_untold().await.unwrap(), main.link.extra.get(FIELD)), (None, None));
}

/// A new main's list still has one that was removed, and that one leads next.
#[tokio::test]
async fn a_computer_that_was_removed_is_no_main_to_one_that_knows() {
    let root = tempfile::tempdir().unwrap();
    let (main, member) = crate::actor::replication::marketplace_replication_tests::pair(root.path()).await;
    let (mut member, _) = member.owner(None).unwrap();
    let doc = documents::verify(main.link.leadership[&1].clone()).unwrap();
    let cert = checkpoint::certificate(&doc).unwrap();
    assert!(member.vouched_tip(&doc, &cert).unwrap());
    member.link.extra.insert(FIELD.into(), json!({"setup": cert.setup.id, "computers": {(&cert.setup.primary): {"operation": short(1), "wipe": false}}}));
    assert!(!member.vouched_tip(&doc, &cert).unwrap());
}

#[test]
fn an_erase_is_asked_for_as_long_as_it_would_have_held() {
    let removed = Removed { operation: short(1), wipe: true, at: Some(1_000) };
    let wipes = |now| removed.request(3, false, now).wipe();
    assert_eq!((wipes(1_000 + left::HOLDS - 1), wipes(1_000 + left::HOLDS)), (true, false));
    // Another operation where the main knows that one: the same from whoever asks.
    let other = |epoch| removed.request(epoch, true, 0).operation.unwrap();
    assert!(other(3) == other(3) && other(3) != other(4) && other(3) != short(1) && other(3).len() == 22);
}

/// What one time of asking comes to (`docs/architecture/relay-traffic.md`, "A new main").
#[tokio::test]
async fn asking_again_says_what_was_removed_and_nothing_else_of_the_list() {
    let (_root, older, later) = copies().await;
    let mut next = older.clone();
    note(&later, &mut next, &key(9)).unwrap();
    let untold = Untold::read(&next).unwrap();
    let computer = asking(&key(1), &untold.computers[&key(1)].request(3, false, 0)).unwrap().to_string().len();
    let phones = |n| json!(Mutation::revoking(vec![untold.phones[0].clone(); n]).unwrap()).to_string().len();
    assert!(computer <= 270 && phones(1) <= 220 && phones(100) <= 7_500, "{computer} {} {}", phones(1), phones(100));
}
