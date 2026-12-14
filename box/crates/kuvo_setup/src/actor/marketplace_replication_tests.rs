use super::*;
use crate::{SetupRuntime, actor::write_link, installer::credentials, marketplace_data};

/// A main and a member of its setup, each with its own identity.
pub(super) async fn pair(root: &std::path::Path) -> (crate::PreparedSetup, crate::PreparedSetup) {
    let home = root.join("member");
    let mut main = SetupRuntime::prepare(&root.join("main"), "Main".into(), false, None)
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
    (main, member)
}

#[tokio::test]
async fn marketplace_library_survives_multipart_replication_and_a_new_main_checkpoint() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("member");
    let (mut main, member) = pair(root.path()).await;
    let (mut member, member_task) = member.owner(None).unwrap();
    let kind = SharedKind::MarketplaceInstallations;
    let file =
        marketplace_data::pack_file("SKILL.md", &vec![b'a'; marketplace_data::SKILL_FILE_LIMIT]);
    let mut skills: Vec<_> = (0..21)
        .map(|i| {
            json!({
                "name": format!("fixture-{i}"), "origin": "folder", "files": [file],
            })
        })
        .collect();
    // The earlier setup remains valid and keeps its checkpoint representation.
    let old_library = json!({"format": 1, "apps": [], "skills": skills});
    let own = main.identity.as_ref().unwrap();
    main.link
        .put(own, kind, old_library.clone(), Some(0), None)
        .unwrap();
    let mut position = main.link.setup().unwrap().position.clone();
    position.epoch += 1;
    let tip = checkpoint::build(&main.files, own, position, None, 2, &main.link).unwrap();
    let (shared, _) =
        checkpoint::resolve(&main.files, &tip, &checkpoint::certificate(&tip).unwrap()).unwrap();
    assert!(shared[&kind].value == old_library);
    let manifest = checkpoint::packet(&main.files, &tip.envelope)
        .unwrap()
        .remove(0);
    assert_eq!(
        main.link
            .marketplace_peer_sequence(&json!({"marketplaceSequence": 0})),
        Some(0)
    );
    skills.push(json!({
        "name": "large", "origin": "github", "source": {
            "repository":"fixture/skills","path":"large","commit":"a".repeat(40)
        }, "files":[file, marketplace_data::pack_file("support.txt", &vec![b'x'; 1800000])]
    }));
    let library = json!({"format": 1, "apps": [], "skills": skills});

    let own = main.identity.as_ref().unwrap();
    main.link
        .put(own, kind, library.clone(), Some(1), None)
        .unwrap();
    let files = main.files.clone();
    let link = &main.link;
    let mut position = link.setup().unwrap().position.clone();
    position.epoch += 1;
    let tip = checkpoint::build(&files, own, position, None, 2, link).unwrap();
    let (shared, _) =
        checkpoint::resolve(&files, &tip, &checkpoint::certificate(&tip).unwrap()).unwrap();
    // The whole library goes apart; every version can read this copy of the same revision.
    let copy = marketplace_data::for_older_computers(&library).unwrap();
    assert!(!marketplace_data::needs_large_skills(&copy));
    assert_eq!(copy["skills"].as_array().unwrap().len(), 21);
    assert_eq!(shared[&kind].sequence, main.link.shared[&kind].sequence);
    assert!(shared[&kind].value == copy);
    assert_eq!(
        main.link
            .marketplace_peer_sequence(&json!({"marketplaceSequence": 1})),
        None
    );
    assert_eq!(
        main.link
            .marketplace_peer_sequence(&json!({"marketplaceSequence": 1,"largeSkills":true})),
        Some(1)
    );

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
    // A valid signature alone cannot replace a good package with corrupt contents.
    let mut bad = documents::verify(replica).unwrap();
    let entry = &mut bad.body["replica"]["marketplaceInstallations"];
    entry["sequence"] = json!(3);
    entry["value"]["skills"][21]["files"][1]["sha256"] = json!("0".repeat(64));
    let signed = documents::sign(&main.own().unwrap().seed, bad.kind, bad.n, bad.body).unwrap();
    assert!(
        member
            .take_replica(documents::verify(signed).unwrap())
            .await
            .is_err()
    );
    assert!(member.link.value(kind) == Some(&library));
    // Routine renewals and older members get the ordinary replica.
    for sequence in [None, Some(member.link.marketplace_sequence())] {
        let small = documents::verify(main.signed_replica(&host, sequence).unwrap()).unwrap();
        assert!(
            small.body["replica"]
                .get("marketplaceInstallations")
                .is_none()
        );
        assert!(small.body["replica"].get("membershipAndAccess").is_some());
    }
    let mut stale = shared.clone();
    assert!(member.link.take_marketplace(&mut stale, true).is_none());
    assert!(!stale.contains_key(&kind), "the whole library here stays");
    drop(member);
    member_task.abort();
    main_task.abort();
    let reopened = SetupRuntime::prepare(&home, "Desk".into(), false, None)
        .await
        .unwrap();
    assert!(reopened.link.value(kind) == Some(&library));

    let own = main.own().unwrap();
    let mut receiver = documents::Parts::default();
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

#[tokio::test]
async fn away_main_refuses_rename() {
    use crate::actor::computer_requests::ComputerRequest;
    use crate::edits::Submitter;
    use kuvo_peers::{reach::Reach, setup_lists::ResidentPeers};
    use std::time::Duration;
    use tokio::sync::oneshot;

    let root = tempfile::tempdir().unwrap();
    let (_, member) = pair(root.path()).await;
    let home = root.path().join("member");
    let run = home.join("run");
    let main = &member.link.setup().unwrap().position.primary;
    Reach::load(&run)
        .unreachable(&run, main, 1_000_000)
        .unwrap();
    let peers = ResidentPeers::start(
        &home,
        member.peer_roster().unwrap(),
        None,
        None,
        std::sync::Arc::new(|| 1_180_001),
    )
    .await
    .unwrap();
    let (mut owner, _task) = member.owner(None).unwrap();
    assert!(owner.handle.heard.set(peers.reader()).is_ok());
    let request = ComputerRequest::Rename {
        key: owner.own().unwrap().public.clone(),
        name: "Office".into(),
    };
    let (reply, answer) = oneshot::channel();
    let response = tokio::time::timeout(Duration::from_secs(1), async {
        owner
            .begin_computer_request(request, Submitter::Computer, reply)
            .await
            .unwrap();
        answer.await.unwrap().unwrap()
    })
    .await
    .unwrap();
    assert_eq!(response.status, 503);
    assert_eq!(response.value["kind"], "renameMainAway");
}
