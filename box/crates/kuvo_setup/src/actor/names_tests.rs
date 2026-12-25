//! No two computers of a setup go by one name.
use super::{replication::marketplace_replication_tests::pair, *};
use crate::{actor::write_link, names};

const ROSTER: SharedKind = SharedKind::MembershipAndAccess;

/// The main computer and its other one (Desk), which came with the name `brought`.
async fn main_with(root: &std::path::Path, brought: &str) -> Owner {
    let (mut main, _) = pair(root).await;
    main.link.shared.get_mut(&ROSTER).unwrap().value["boxes"][1]["name"] = json!(brought);
    write_link(&main.files, &main.link, main.kind).unwrap();
    let (mut main, _) = main.owner(None).unwrap();
    main.lease.hold(&main.link);
    main
}

fn called(owner: &Owner) -> Vec<String> {
    let chosen = names::chosen(&owner.link);
    owner.roster().unwrap().boxes.iter().map(|peer| names::of(&chosen, peer)).collect()
}

/// What's saved of the setup, and the number of its signed list of computers: what's sent when
/// it changes, and only then.
fn saved(owner: &Owner) -> (std::collections::BTreeMap<String, u64>, Value) {
    (
        owner.link.shared.iter().map(|(kind, entry)| (format!("{kind:?}"), entry.sequence)).collect(),
        owner.link.extra.get("own").cloned().unwrap_or_default(),
    )
}

#[tokio::test]
async fn computers_with_names_of_their_own_cost_nothing_at_start() {
    let root = tempfile::tempdir().unwrap();
    let mut main = main_with(root.path(), "Desk").await;
    main.refresh_exports().await.unwrap();
    let before = saved(&main);
    main.number_doubles().await.unwrap();
    main.refresh_exports().await.unwrap();
    assert_eq!((called(&main), saved(&main)), (vec!["Main".into(), "Desk".into()], before));
}

#[tokio::test]
async fn a_double_from_before_is_numbered_once() {
    let root = tempfile::tempdir().unwrap();
    let mut main = main_with(root.path(), "main").await;
    main.refresh_exports().await.unwrap();
    let first = saved(&main);
    main.number_doubles().await.unwrap();
    main.refresh_exports().await.unwrap();
    assert_eq!(called(&main), ["Main", "main 2"]);
    let fixed = saved(&main);
    assert_eq!(fixed.0[&format!("{ROSTER:?}")], first.0[&format!("{ROSTER:?}")] + 1);
    assert_ne!(fixed.1, first.1, "its list of computers is signed again");
    // A second start changes nothing and has nothing to send.
    main.number_doubles().await.unwrap();
    main.refresh_exports().await.unwrap();
    assert_eq!(saved(&main), fixed);
}

#[tokio::test]
async fn a_name_in_use_is_refused_and_the_old_one_stays() {
    let root = tempfile::tempdir().unwrap();
    let mut main = main_with(root.path(), "Desk").await;
    let desk = main.roster().unwrap().boxes[1].key.clone();
    let answer = main.rename_computer(desk.clone(), " MAIN ".into(), edits::Submitter::Computer).await.unwrap();
    assert_eq!((answer.status, answer.value["message"].as_str()), (409, Some("Another of your computers is called Main. Choose another name.")));
    assert_eq!(called(&main), ["Main", "Desk"]);
    // Its own name in other letters is its own to write.
    let answer = main.rename_computer(desk.clone(), "DESK".into(), edits::Submitter::Computer).await.unwrap();
    assert_eq!((answer.status, called(&main)), (200, vec!["Main".into(), "DESK".into()]));

    // The same for one an older app or computer filed as an edit.
    let view = edits::view(&main.files, &main.link, edits::Target { kind: SharedKind::SetupNames }, false).unwrap();
    let edit = edits::Edit::read(json!({
        "ref": {"kind": "setupNames"}, "operation": "op_rename", "baseRevision": view["revision"], "fields": {desk: "main"},
    })).unwrap();
    let mut filed = edits::Outgoing::stage(&main.files, &main.link, &main.own().unwrap().public, edit, edits::Submitter::Computer).unwrap();
    main.deliver_edit(&mut filed).await.unwrap();
    assert_eq!((filed.receipt["status"].as_str(), filed.receipt["message"].as_str()),
        (Some("interrupted"), Some("Another of your computers is called Main. Choose another name.")));
    assert_eq!(called(&main), ["Main", "DESK"]);
}
