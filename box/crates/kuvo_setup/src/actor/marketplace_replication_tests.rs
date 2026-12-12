use super::*;
use crate::{
    SetupRuntime,
    actor::write_link,
    installer::credentials,
    marketplace_data,
};

#[tokio::test]
async fn marketplace_library_survives_multipart_replication_and_a_new_main_checkpoint() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("member");
    let mut main = SetupRuntime::prepare(&root.path().join("main"), "Main".into(), false, None)
        .await
        .unwrap();
    let mut member = SetupRuntime::prepare(&home, "Desk".into(), false, None)
        .await
        .unwrap();
    let roster = SharedKind::MembershipAndAccess;
    let desk = member.link.shared[&roster].value["boxes"][0].clone();
    main.link.shared.get_mut(&roster).unwrap().value["boxes"]
        .as_array_mut()
        .unwrap()
        .push(desk);
    member.link.shared = main.link.shared.clone();
    member.link.shared_setup = main.link.shared_setup.clone();
    member.link.setup = main.link.setup.clone();
    member.link.setup.as_mut().unwrap().role = Role::Member;
    member.link.leadership = main.link.leadership.clone();
    for envelope in checkpoint::packet(&main.files, &main.link.leadership[&1]).unwrap() {
        let doc = documents::verify(envelope).unwrap();
        if doc.kind == Kind::SetupCheckpoint {
            checkpoint::preserve(&member.files, &doc).unwrap();
        }
    }
    write_link(&member.files, &member.link, member.kind).unwrap();
    let old = member.link.shared.clone();
    let (mut member, member_task) = member.owner(None).unwrap();
    let kind = SharedKind::MarketplaceInstallations;
    let file =
        marketplace_data::pack_file("SKILL.md", &vec![b'a'; marketplace_data::SKILL_FILE_LIMIT]);
    let skills: Vec<_> = (0..21)
        .map(|i| {
            json!({
                "name": format!("fixture-{i}"), "origin": "folder", "files": [file],
            })
        })
        .collect();
    let library = json!({"format": 1, "apps": [], "skills": skills});

    let own = main.identity.as_ref().unwrap();
    main.link
        .put(own, kind, library.clone(), Some(0), None)
        .unwrap();
    let files = main.files.clone();
    let link = &main.link;
    let mut position = link.setup().unwrap().position.clone();
    position.epoch += 1;
    let tip = checkpoint::build(&files, own, position, None, 2, link).unwrap();
    let (shared, _) =
        checkpoint::resolve(&files, &tip, &checkpoint::certificate(&tip).unwrap()).unwrap();
    assert!(shared[&kind].value == library);

    let (main, main_task) = main.owner(None).unwrap();
    let host = main.host(&member.own().unwrap().public).unwrap();
    assert!(!main.link.marketplace_ready(None));
    assert!(
        !main
            .link
            .marketplace_ready(Some(member.link.marketplace_sequence()))
    );
    let replica = main
        .signed_replica(&host, Some(member.link.marketplace_sequence()))
        .unwrap();
    for part in documents::split(&replica).unwrap().into_iter().rev() {
        member
            .receive_docs(
                main.own().unwrap().key,
                &main.own().unwrap().public,
                &json!({"part":part}),
            )
            .await
            .unwrap();
    }
    assert!(member.link.value(kind) == Some(&library));
    assert!(
        main.link
            .marketplace_ready(Some(member.link.marketplace_sequence()))
    );
    // Routine renewals and older members get the ordinary replica.
    for sequence in [None, Some(member.link.marketplace_sequence())] {
        let small = documents::verify(main.signed_replica(&host, sequence).unwrap()).unwrap();
        assert!(small.body["replica"].get("marketplaceInstallations").is_none());
        assert!(small.body["replica"].get("membershipAndAccess").is_some());
    }
    let mut stale = old;
    member.link.keep_newer_marketplace(&mut stale);
    assert!(stale[&kind].value == library);
    drop(member);
    member_task.abort();
    main_task.abort();
    let reopened = SetupRuntime::prepare(&home, "Desk".into(), false, None)
        .await
        .unwrap();
    assert!(reopened.link.value(kind) == Some(&library));

    let own = main.own().unwrap();
    let mut receiver = documents::Parts::default();
    let manifest = checkpoint::packet(&files, &tip.envelope).unwrap().remove(0);
    let mut received = None;
    for part in documents::split(&manifest).unwrap() {
        received = receiver.receive(own.key, part).unwrap();
    }
    assert!(received.unwrap().envelope == manifest);

    let work = json!({"marketplace": library});
    let mut joining = credentials::Parts::default();
    let mut seed = credentials::Parts::default();
    let mut received = None;
    for part in credentials::split(&serde_json::to_vec(&work).unwrap()).unwrap() {
        assert!(seed.receive(part.clone()).is_none());
        received = joining.receive_work(part);
    }
    assert!(received.unwrap() == work);

    // Other signed data cannot consume the library's allowance.
    let padding = "x".repeat(documents::MAX_BYTES);
    assert_eq!(
        documents::sign(
            &own.seed,
            Kind::SetupShared,
            1,
            object(json!({
                "replica": shared, "padding": padding
            }))
        ),
        Err(documents::Error::Size)
    );
}
