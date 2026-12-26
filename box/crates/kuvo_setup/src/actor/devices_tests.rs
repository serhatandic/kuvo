//! An app's access is held by the computer that let it in, and ends with that computer.
use super::{replication::marketplace_replication_tests::pair, *};
use crate::{actor::write_link, model::Membership};

const ROSTER: SharedKind = SharedKind::MembershipAndAccess;

fn app(n: u8, by: Option<&str>) -> Value {
    let mut row = json!({"key": kuvo_wire::keys::encode(&[n; 32]), "name": "App", "pairing": format!("pairing{n}"), "kind": "desktop"});
    if let Some(by) = by {
        row["by"] = json!(by);
    }
    row
}

/// The main computer of two, with these apps in its saved list.
async fn main_with(root: &std::path::Path, apps: impl Fn(&Membership) -> Vec<Value>) -> Owner {
    let (mut main, _) = pair(root).await;
    let apps = apps(&main.link.member_list().unwrap());
    main.link.shared.get_mut(&ROSTER).unwrap().value["devices"] = json!({"phones": apps, "removed": []});
    write_link(&main.files, &main.link, main.kind).unwrap();
    let (mut main, _) = main.owner(None).unwrap();
    main.lease.hold(&main.link);
    main
}

fn saved(owner: &Owner) -> (u64, Value) {
    let entry = &owner.link.shared[&ROSTER];
    (entry.sequence, entry.value["devices"].clone())
}

#[tokio::test]
async fn an_app_no_computer_here_answers_for_is_refused_and_leaves_the_list_once() {
    let root = tempfile::tempdir().unwrap();
    // One of a computer here, one from before the record, and one whose computer an older main removed.
    let main = &mut main_with(root.path(), |roster| vec![app(31, Some(&roster.boxes[1].key)), app(32, None), app(33, Some("gone"))]).await;
    let (first, devices) = saved(main);
    assert_eq!(devices["phones"].as_array().unwrap().len(), 3);
    let roster = main.roster().unwrap();
    let own = main.own().unwrap().public.clone();
    let mut let_in: Vec<_> = main.link.grants(&roster, &own).into_keys().collect();
    let_in.sort();
    assert_eq!(let_in, [[31; 32], [32; 32]], "the one whose computer left is refused before anything is saved");

    main.end_unvouched_devices().await.unwrap();
    let kept = json!({"phones": [app(31, Some(&roster.boxes[1].key))], "removed": []});
    assert_eq!(saved(main), (first + 1, kept.clone()), "in one save, and not as revoked");
    main.end_unvouched_devices().await.unwrap();
    assert_eq!(saved(main), (first + 1, kept), "nothing to save or send again");
}

#[tokio::test]
async fn removing_a_computer_ends_its_apps_in_the_same_save() {
    let root = tempfile::tempdir().unwrap();
    let main = &mut main_with(root.path(), |roster| vec![app(31, Some(&roster.boxes[0].key)), app(32, Some(&roster.boxes[1].key))]).await;
    let (first, _) = saved(main);
    let roster = main.roster().unwrap();
    let request = serde_json::from_value(json!({"operation": kuvo_wire::keys::encode(&[7; 16])})).unwrap();
    let answer = main.unlink_computer(roster.boxes[1].key.clone(), request, edits::Submitter::Computer).await.unwrap();
    assert_eq!(answer.status, 200, "{}", answer.value);
    assert_eq!(saved(main), (first + 1, json!({"phones": [app(31, Some(&roster.boxes[0].key))], "removed": []})));
}

/// What the record adds to the list of computers, which goes only when it changes. (relay-traffic.md)
#[test]
fn the_record_costs_51_bytes_an_app() {
    let by = kuvo_wire::keys::encode(&[7; 32]);
    assert_eq!(app(31, Some(&by)).to_string().len() - app(31, None).to_string().len(), 51);
}
