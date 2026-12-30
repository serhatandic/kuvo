use super::*;
use crate::{SetupRuntime, actor::write_link, installer::credentials, marketplace_data};

/// A main and a member of its setup, each with its own identity.
pub(in crate::actor) async fn pair(root: &std::path::Path) -> (crate::PreparedSetup, crate::PreparedSetup) {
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
    write_link(&main.files, &main.link, main.kind).unwrap();
    write_link(&member.files, &member.link, member.kind).unwrap();
    (main, member)
}

/// Answers `/setup-lease` as a test says to each request.
pub(super) async fn lease_relay(listener: tokio::net::TcpListener, mut answer: impl FnMut(Value) -> Value) {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    loop {
        let mut stream = BufReader::new(listener.accept().await.unwrap().0);
        let mut length = 0;
        loop {
            let mut line = String::new();
            assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" { break; }
            if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                length = n.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        stream.read_exact(&mut body).await.unwrap();
        let request: Value = serde_json::from_slice(&body).unwrap();
        let data = kuvo_wire::keys::decode(request["data"].as_str().unwrap()).unwrap();
        let reply = answer(serde_json::from_slice(&data).unwrap());
        let status = if reply.is_null() { "409 Conflict" } else { "200 OK" };
        let reply = reply.to_string();
        stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).as_bytes()).await.unwrap();
    }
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
            .take_from_main(documents::verify(signed).unwrap())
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
async fn a_rename_survives_a_new_main_checkpoint_on_a_sleeping_member() {
    use marketplace_data::{blobs, pack_file, parse_installations};
    let root = tempfile::tempdir().unwrap();
    let (mut main, mut member) = pair(root.path()).await;
    let successor = SetupRuntime::prepare(&root.path().join("next"), "Next".into(), false, None)
        .await
        .unwrap();
    let roster = SharedKind::MembershipAndAccess;
    let peer = successor.link.shared[&roster].value["boxes"][0].clone();
    main.link.shared.get_mut(&roster).unwrap().value["boxes"]
        .as_array_mut()
        .unwrap()
        .push(peer);
    let kind = SharedKind::MarketplaceInstallations;
    let skill = |name: &str, len| {
        let file = pack_file("SKILL.md", &vec![b'x'; len]);
        let doc = json!({"format":1,"apps":[],"skills":[{"name":name,"origin":"created","files":[file]}]});
        parse_installations(Some(&doc)).unwrap()
    };
    // The old package would not fit an older writer. The edit renames and shrinks it.
    let old = skill("before", marketplace_data::SKILL_FILE_LIMIT + 1);
    let own = main.identity.as_ref().unwrap();
    let first = blobs::store(main.files.root(), &old).unwrap();
    main.link.put(own, kind, first, Some(0), None).unwrap();
    member.link.shared = main.link.shared.clone();
    blobs::store(member.files.root(), &old).unwrap();
    write_link(&member.files, &member.link, member.kind).unwrap();
    let (mut member, task) = member.owner(None).unwrap();
    let revision = member.link.marketplace_sequence();

    let renamed = skill("after", 32);
    let next = blobs::store(main.files.root(), &renamed).unwrap();
    main.link
        .put(own, kind, next, Some(revision), None)
        .unwrap();
    blobs::store(successor.files.root(), &renamed).unwrap();
    let signer = successor.identity.as_ref().unwrap();
    let mut position = main.link.setup().unwrap().position.clone();
    position.epoch += 1;
    position.primary = signer.public.clone();
    let tip = checkpoint::build(
        &successor.files,
        signer,
        position.clone(),
        Some(own.public.clone()),
        2,
        &main.link,
    )
    .unwrap();
    for envelope in checkpoint::packet(&successor.files, &tip.envelope).unwrap() {
        let doc = documents::verify(envelope).unwrap();
        if doc.kind == Kind::SetupCheckpoint {
            checkpoint::preserve(&member.files, &doc).unwrap();
        }
    }
    let now = json!({"wall":0,"uptime":0});
    member.lease.seen = Some(
        serde_json::from_value(json!({
            "setup":position.id,"holder":signer.public,"sign":signer.sign,"term":2,
            "expires":0,"high":0,"relayHost":false,"since":now,"validAfter":now,"duration":0
        }))
        .unwrap(),
    );
    member.take_tip(tip).await.unwrap();
    let state = member.handle.marketplace_setup().unwrap();
    assert_eq!(state.primary, signer.public);
    assert_eq!(state.sequence, revision + 1);
    let held = blobs::load(member.files.root(), state.value.as_ref()).unwrap();
    assert_eq!(
        held.skills
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        ["after"]
    );
    assert!(state.kept.is_empty());
    task.abort();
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

#[tokio::test]
async fn a_signed_head_wakes_the_member_but_a_missing_file_cannot_replace_its_copy() {
    use marketplace_data::{blobs, pack_file, parse_installations};
    let root = tempfile::tempdir().unwrap();
    let (mut main, member) = pair(root.path()).await;
    let (mut member, member_task) = member.owner(None).unwrap();
    let kind = SharedKind::MarketplaceInstallations;
    let bytes = b"---\nname: notes\n---\nTest";
    let skill = json!({"name":"notes","origin":"folder","files":[pack_file("SKILL.md",bytes)]});
    let inline = json!({"format":1,"skills":[skill],"apps":[]});
    let manifest = blobs::store(main.files.root(), &parse_installations(Some(&inline)).unwrap()).unwrap();
    main.link.put(main.identity.as_ref().unwrap(), kind, manifest.clone(), None, None).unwrap();
    let (main, main_task) = main.owner(None).unwrap();
    let host = main.host(&member.own().unwrap().public).unwrap();
    for sequence in [None, Some(0), Some(1)] {
        let doc = documents::verify(main.signed_replica(&host, sequence).unwrap()).unwrap();
        assert_eq!(doc.body["marketplaceHead"], 1);
        assert!(doc.body["replica"].get("marketplaceInstallations").is_none());
        member.take_from_main(doc).await.unwrap();
    }
    assert!(member.handle.marketplace_setup().unwrap().behind);
    assert!(!main.link.marketplace_ready(main.link.marketplace_peer_sequence(
        &json!({"marketplaceSequence":1, "largeSkills":true}))));
    let position = &main.link.setup().unwrap().position;
    let snapshot = json!(documents::sign(&main.own().unwrap().seed, Kind::SetupShared, 1,
        object(json!({"id":position.id,"epoch":position.epoch,"marketplaceSnapshot":manifest}))).unwrap());
    assert!(member.accept_marketplace_snapshot(snapshot.clone()).await.is_err());
    assert_eq!(member.link.marketplace_sequence(), 0);
    let digest = marketplace_data::sha256_hex(bytes);
    let file = blobs::directory(member.files.root()).join(&digest);
    kuvo_store::files::write_atomic(&file, &vec![0; bytes.len()]).unwrap();
    assert!(member.accept_marketplace_snapshot(snapshot.clone()).await.is_err());
    assert_eq!(member.link.marketplace_sequence(), 0);
    blobs::put(member.files.root(), &digest, bytes).unwrap();
    member.accept_marketplace_snapshot(snapshot).await.unwrap();
    assert!(!member.handle.marketplace_setup().unwrap().behind);
    assert_eq!(member.link.value(kind), Some(&manifest));
    assert_eq!(json!(blobs::load(member.files.root(), member.link.value(kind)).unwrap()), inline);
    member_task.abort();
    main_task.abort();
}

#[tokio::test]
async fn takeover_waits_for_the_highest_announced_skill_revision_and_its_files() {
    use marketplace_data::{blobs, pack_file, parse_installations};
    let root = tempfile::tempdir().unwrap();
    let (mut main, member) = pair(root.path()).await;
    let (mut member, task) = member.owner(None).unwrap();
    let kind = SharedKind::MarketplaceInstallations;
    let bytes = vec![b'x'; marketplace_data::SKILL_FILE_LIMIT + 1];
    let inline = json!({"format":1,"apps":[],"skills":[{"name":"notes","origin":"folder",
        "files":[pack_file("SKILL.md",&bytes)]}]});
    let state = parse_installations(Some(&inline)).unwrap();
    let manifest = blobs::store(main.files.root(), &state).unwrap();
    let own = main.identity.as_ref().unwrap();
    main.link.put(own, kind, manifest.clone(), None, None).unwrap();
    let (mut main, main_task) = main.owner(None).unwrap();
    let host = main.host(&member.own().unwrap().public).unwrap();
    let first = main.signed_replica(&host, Some(0)).unwrap();
    let mut newer = state.clone();
    newer.skills[0].name = "renamed".into();
    let next = blobs::store(main.files.root(), &newer).unwrap();
    let signer = main.identity.as_ref().unwrap();
    main.link.put(signer, kind, next.clone(), Some(1), None).unwrap();
    let latest = main.signed_replica(&host, Some(0)).unwrap();
    member.take_from_main(documents::verify(latest).unwrap()).await.unwrap();
    member.take_from_main(documents::verify(first).unwrap()).await.unwrap();
    let position = &main.link.setup().unwrap().position;
    let snapshot = |n, value: Value| json!(documents::sign(&signer.seed, Kind::SetupShared, n,
        object(json!({"id":position.id,"epoch":position.epoch,"marketplaceSnapshot":value}))).unwrap());
    blobs::store(member.files.root(), &state).unwrap();
    member.accept_marketplace_snapshot(snapshot(1, manifest)).await.unwrap();
    let own = member.own().unwrap();
    let now = json!({"wall":0,"uptime":0});
    member.lease.seen = Some(serde_json::from_value(json!({
        "setup":position.id,"holder":own.public,"sign":own.sign,"term":2,
        "expires":0,"high":0,"relayHost":false,"since":now,"validAfter":now,"duration":0
    })).unwrap());
    assert!(!member.marketplace_can_lead().await);
    assert!(member.handle.marketplace_setup().unwrap().behind);
    member.accept_marketplace_snapshot(snapshot(2, next)).await.unwrap();
    let path = blobs::directory(member.files.root()).join(marketplace_data::sha256_hex(&bytes));
    std::fs::remove_file(path).unwrap();
    assert!(!member.marketplace_can_lead().await);
    blobs::store(member.files.root(), &newer).unwrap();
    assert!(member.marketplace_can_lead().await);
    member.promote().await.unwrap();
    let accepted = member.handle.marketplace_setup().unwrap();
    assert!(accepted.main_here);
    assert_eq!(accepted.sequence, 2);
    assert_eq!(blobs::load(member.files.root(), accepted.value.as_ref()).unwrap(), newer);
    task.abort();
    main_task.abort();
}

/// The relay is the only stand-in. It keeps reporting an expired lease until
/// this computer actually claims it. No file server is left to answer a fetch.
#[tokio::test]
async fn a_main_leaving_mid_download_cannot_stop_takeover_past_two_minutes() {
    use marketplace_data::{blobs, pack_file, parse_installations};
    // A fresh grant can also be waiting after a restart. It must be
    // honoured on the first read, even if the download is still pending.
    for (missing_local_file, already_granted) in [(false, false), (true, false), (false, true)] {
        let root = tempfile::tempdir().unwrap();
        let (mut main, mut member) = pair(root.path()).await;
        let kind = SharedKind::MarketplaceInstallations;
        let package = |bytes: &[u8]| parse_installations(Some(&json!({
            "format":1,"apps":[],"skills":[{"name":"notes","origin":"folder",
            "files":[pack_file("SKILL.md",bytes)]}]
        }))).unwrap();
        let old = package(b"previous");
        let saved = blobs::store(main.files.root(), &old).unwrap();
        main.link.put(main.identity.as_ref().unwrap(), kind, saved.clone(), None, None).unwrap();
        member.link.shared = main.link.shared.clone();
        if !missing_local_file {
            blobs::store(member.files.root(), &old).unwrap();
        }
        write_link(&member.files, &member.link, member.kind).unwrap();
        let new = blobs::store(main.files.root(), &package(b"latest")).unwrap();
        main.link.put(main.identity.as_ref().unwrap(), kind, new, Some(1), None).unwrap();
        let (main, main_task) = main.owner(None).unwrap();
        let (mut member, task) = member.owner(None).unwrap();
        let host = main.host(&member.own().unwrap().public).unwrap();
        let head = main.signed_replica(&host, Some(1)).unwrap();
        member.take_from_main(documents::verify(head).unwrap()).await.unwrap();
        assert!(member.handle.marketplace_setup().unwrap().behind);

        let address = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        member.link.relay = Some(format!("ws://{}", address.local_addr().unwrap()));
        member.lease = lease::Client::new(&member.files, &member.link, true).unwrap();
        let old_holder = json!({"holder":main.own().unwrap().public, "sign":main.own().unwrap().sign,
            "term":1,"expires":1,"high":0});
        let successor = json!({"holder":member.own().unwrap().public, "sign":member.own().unwrap().sign,
            "term":2,"expires":200000,"high":0});
        // A previous transfer request must not wipe the computer with the new file.
        member.link.extra.insert(crate::actor::handover::UNLINK_AFTER.into(), json!({
            "setup":main.link.setup().unwrap().position.id, "epoch":1,
            "key":main.own().unwrap().public, "wipe":true
        }));
        drop(main);
        main_task.abort();
        let relay = tokio::spawn(lease_relay(address, move |request| {
            if already_granted || request["action"] == "claim" {
                json!({"lease":successor,"remaining":60000})
            } else {
                json!({"lease":old_holder,"remaining":0,"takeoverIn":0})
            }
        }));
        for offset in [0, 60_000, 120_000] {
            member.files.write("run/test-setup-clock.json", &json!({"offset":offset})).unwrap();
            member.observe_lease(None).await.unwrap();
            member.refresh();
            let state = member.handle.marketplace_setup().unwrap();
            let due = already_granted || offset == 120_000;
            assert_eq!(state.main_here, due);
            assert_eq!(state.waiting_for_skills, !due);
            assert_eq!(state.value.as_ref(), Some(&saved));
            if due { break; }
        }
        assert!(member.can_write().is_ok());
        assert!(member.next.is_some());
        assert!(!member.link.extra.contains_key(crate::actor::handover::UNLINK_AFTER));
        assert_eq!(member.roster().unwrap().boxes.len(), 2);
        let tip = documents::verify(member.link.leadership[&2].clone()).unwrap();
        let (shared, _) = checkpoint::resolve(&member.files, &tip, &checkpoint::certificate(&tip).unwrap()).unwrap();
        if missing_local_file {
            assert_eq!(shared[&kind].value["skillsLeftOut"], json!(["notes"]));
            assert!(blobs::inline(member.files.root(), &saved, true).is_err());
        } else {
            assert_eq!(blobs::load(member.files.root(), Some(&shared[&kind].value)).unwrap(), old);
        }
        relay.abort();
        task.abort();
    }
}
