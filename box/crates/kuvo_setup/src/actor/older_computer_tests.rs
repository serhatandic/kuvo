//! A setup with a computer that hasn't updated yet. Larger skills must not cost it what it
//! has, and it must not cost the updated ones theirs if it takes the lead.
use super::{marketplace_replication_tests::pair, *};
use crate::{
    actor::write_link,
    marketplace_data::{Installations, pack_file, removal_for},
    model::{Entry, Link},
};

const KIND: SharedKind = SharedKind::MarketplaceInstallations;

/// How a computer still on 0.8.0-beta.64 reads setup documents. Follows `documents::verify`,
/// `Owner::take_tip`, `Owner::take_replica` and `valid_installed_skill` as they were in
/// 36ae66d43a, so today's readers can change without changing what it stands for.
mod released {
    use super::*;
    use crate::marketplace_data::{parse_installations, valid_catalog_skill_files};
    use kuvo_wire::documents::Envelope;

    const MAX_BYTES: usize = 512 * 1024;

    // beta.64 discarded everything outside this set before decoding entries.
    pub(super) fn shared(mut values: Value) -> Result<Shared, Error> {
        values.as_object_mut().ok_or(Error::Invalid("shared values"))?.retain(|name, _| {
            matches!(name.as_str(),
                "setupNames" | "membershipAndAccess" | "setupDeparture"
                | "setupSecurityAndReleaseChoice" | "queueNumberAllocation" | "queueLabels"
                | "ownershipAssignments" | "ownershipRecovery" | "marketplaceInstallations"
                | "vaultCatalog" | "setupPersonalities" | "setupTimeZone" | "setupStarredModels"
                | "setupUsageDisplay" | "setupAnalytics" | "setupInstructions" | "setupQueueUse"
                | "setupSubagents" | "setupWhatsNewSeen")
        });
        serde_json::from_value(values).map_err(|_| Error::Invalid("shared values"))
    }

    fn verify(envelope: Envelope) -> Result<Document, Error> {
        if envelope.d.len() > (MAX_BYTES * 4).div_ceil(3) {
            return Err(documents::Error::Size.into());
        }
        Ok(documents::verify(envelope)?)
    }

    /// The checkpoint's values replace this computer's, whatever they leave out.
    pub(super) fn take_tip(link: &Link, packet: Vec<Envelope>) -> Result<Link, Error> {
        let docs = packet
            .into_iter()
            .map(verify)
            .collect::<Result<Vec<_>, _>>()?;
        let find = |kind: Kind| {
            docs.iter()
                .find(|doc| doc.kind == kind && !doc.body.contains_key("archive"))
                .ok_or(Error::Conflict)
        };
        let (tip, manifest) = (find(Kind::Leadership)?, find(Kind::SetupCheckpoint)?);
        let cert = checkpoint::certificate(tip)?;
        let shared = shared(json!(checkpoint::manifest(manifest)?.shared))?;
        let sign = encode(&tip.origin);
        membership(&shared, &cert.setup, &sign)?;
        let mut next = link.clone();
        next.setup = Some(new_setup(cert.setup, sign, Role::Member));
        next.shared = shared;
        next.leadership.insert(tip.n, tip.envelope.clone());
        Ok(next)
    }

    pub(super) fn take_replica(link: &Link, envelope: Envelope) -> Result<Link, Error> {
        #[derive(Deserialize)]
        struct Replica {
            id: String,
            epoch: u64,
            replica: Value,
        }
        let doc = verify(envelope)?;
        let setup = link.setup()?;
        if setup.role != Role::Member
            || setup.sign != encode(&doc.origin)
            || setup.position.epoch != doc.n
        {
            return Ok(link.clone());
        }
        let given: Replica = serde_json::from_value(Value::Object(doc.body))
            .map_err(|_| Error::Invalid("setup replica"))?;
        if given.id != setup.position.id || given.epoch != setup.position.epoch {
            return Ok(link.clone());
        }
        let replica = shared(given.replica)?;
        validate_shared(&replica)?;
        membership(&replica, &setup.position, &setup.sign)?;
        // One older or disagreeing value set the whole copy aside.
        if replica.iter().any(|(kind, entry)| {
            link.shared.get(kind).is_some_and(|old| {
                old.sequence > entry.sequence
                    || (old.sequence == entry.sequence && old.value != entry.value)
            })
        }) {
            return Ok(link.clone());
        }
        let mut next = link.clone();
        next.shared.extend(replica);
        Ok(next)
    }

    /// Its Marketplace reads no library as an empty one, and then removes the skills and
    /// integration sign-ins it had. One skill over the old limits makes all of it unreadable.
    pub(super) fn library(link: &Link) -> Result<Installations, String> {
        let state = parse_installations(link.value(KIND))?;
        if state
            .skills
            .iter()
            .all(|skill| valid_catalog_skill_files(&skill.files))
        {
            Ok(state)
        } else {
            Err("The saved Marketplace data could not be read.".into())
        }
    }
}

fn app(id: &str) -> Value {
    json!({
        "id": id, "title": id, "category": "Custom", "summary": "Fixture",
        "url": format!("https://{id}.example.test/mcp"), "auth": "token", "origin": "custom"
    })
}

fn small(name: &str) -> Value {
    json!({"name": name, "origin": "folder", "files": [pack_file("SKILL.md", name.as_bytes())]})
}

/// Over the old file count, and small enough to fit every older size limit.
fn many_files(name: &str) -> Value {
    let mut files = vec![pack_file("SKILL.md", name.as_bytes())];
    files.extend((0..100).map(|i| pack_file(&format!("shared/{i}.md"), b"x")));
    json!({
        "name": name, "origin": "github", "files": files,
        "source": {"repository": "fixture/skills", "path": name, "commit": "a".repeat(40)}
    })
}

fn library(apps: &[Value], skills: &[Value]) -> Value {
    json!({"format": 1, "apps": apps, "skills": skills})
}

fn apps(state: &Installations) -> Vec<&str> {
    state.apps.iter().map(|app| app.id.as_str()).collect()
}

fn skills(state: &Installations) -> Vec<&str> {
    state.skills.iter().map(|skill| skill.name.as_str()).collect()
}

fn save(main: &mut crate::PreparedSetup, value: Value) {
    let own = main.identity.as_ref().unwrap();
    main.link.put(own, KIND, value, None, None).unwrap();
}

/// What every member is sent when a new main takes the lead.
fn new_lead(main: &crate::PreparedSetup) -> Vec<documents::Envelope> {
    let own = main.identity.as_ref().unwrap();
    let mut position = main.link.setup().unwrap().position.clone();
    position.epoch += 1;
    let tip = checkpoint::build(&main.files, own, position, None, 2, &main.link).unwrap();
    checkpoint::packet(&main.files, &tip.envelope).unwrap()
}

fn older(member: &crate::PreparedSetup, main: &crate::PreparedSetup) -> Link {
    let mut link = member.link.clone();
    link.shared = released::shared(json!(main.link.shared)).unwrap();
    link
}

#[tokio::test]
async fn an_older_computer_keeps_its_library_when_the_main_changes() {
    let root = tempfile::tempdir().unwrap();
    let (mut main, member) = pair(root.path()).await;
    save(&mut main, library(&[app("notes")], &[small("small")]));
    let old = older(&member, &main);
    assert_eq!(apps(&released::library(&old).unwrap()), ["notes"]);

    save(
        &mut main,
        library(&[app("notes")], &[small("small"), many_files("large")]),
    );
    let old = released::take_tip(&old, new_lead(&main)).unwrap();
    let state = released::library(&old).unwrap();
    assert_eq!(
        apps(&state),
        ["notes"],
        "losing the integration deletes this computer's only copy of its sign-in"
    );
    assert_eq!(skills(&state), ["small"]);
}

#[tokio::test]
async fn an_older_computer_never_takes_an_emptied_library_for_one_too_big_for_it() {
    let root = tempfile::tempdir().unwrap();
    let (mut main, member) = pair(root.path()).await;
    save(&mut main, library(&[app("notes")], &[small("small")]));
    let old = older(&member, &main);
    let full = pack_file(
        "SKILL.md",
        &vec![b'a'; crate::marketplace_data::SKILL_FILE_LIMIT],
    );
    let mut all = vec![small("small"), many_files("large")];
    all.extend(
        (0..12).map(|i| json!({"name": format!("full-{i}"), "origin": "folder", "files": [full]})),
    );
    save(&mut main, library(&[app("notes")], &all));
    // Refusing the new lead is safe: it keeps what it had until it updates.
    if let Ok(next) = released::take_tip(&old, new_lead(&main)) {
        let state = released::library(&next).unwrap();
        assert_eq!(apps(&state), ["notes"]);
        assert!(skills(&state).contains(&"small"));
    }
}

#[tokio::test]
async fn ordinary_copies_keep_an_older_or_unknown_computer_current() {
    let root = tempfile::tempdir().unwrap();
    let (mut main, member) = pair(root.path()).await;
    save(&mut main, library(&[app("notes")], &[small("small")]));
    let old = older(&member, &main);
    let peer = member.identity.as_ref().unwrap().public.clone();
    save(
        &mut main,
        library(
            &[app("notes"), app("mail")],
            &[small("small"), small("second"), many_files("large")],
        ),
    );
    let (main, task) = main.owner(None).unwrap();
    // (Nothing heard from it: it may be older, so it's sent only what every version reads.)
    let host = main.host(&peer).unwrap();
    let old = released::take_replica(&old, main.signed_replica(&host, None).unwrap()).unwrap();
    let state = released::library(&old).unwrap();
    assert_eq!(apps(&state), ["notes", "mail"]);
    assert_eq!(skills(&state), ["small", "second"]);
    task.abort();
}

#[tokio::test]
async fn a_member_never_passes_on_a_library_an_older_computer_cannot_read() {
    let root = tempfile::tempdir().unwrap();
    let (mut main, member) = pair(root.path()).await;
    save(&mut main, library(&[app("notes")], &[small("small")]));
    let mut old = older(&member, &main);
    save(
        &mut main,
        library(&[app("notes")], &[small("small"), many_files("large")]),
    );
    let (main, main_task) = main.owner(None).unwrap();
    let (mut member, member_task) = member.owner(None).unwrap();
    let host = main.host(&member.own().unwrap().public).unwrap();
    let full = main.signed_replica(&host, Some(0)).unwrap();
    assert!(
        full.d.len() < documents::MAX_BYTES,
        "an older computer would accept this document"
    );
    member
        .take_from_main(documents::verify(full).unwrap())
        .await
        .unwrap();
    assert_eq!(
        member.link.value(KIND),
        main.link.value(KIND),
        "the updated member has the whole library"
    );
    // This is the one copy `receive_digest` passes on while the main is away.
    if let Some(doc) = document::cached(&member.link, Kind::SetupShared) {
        old = released::take_replica(&old, doc.envelope).unwrap();
    }
    let state = released::library(&old).expect("its Marketplace stays readable");
    assert_eq!(apps(&state), ["notes"]);
    assert_eq!(skills(&state), ["small"]);
    main_task.abort();
    member_task.abort();
}

#[tokio::test]
async fn updated_computers_keep_larger_skills_and_settings_under_an_older_main() {
    let root = tempfile::tempdir().unwrap();
    let (mut main, mut member) = pair(root.path()).await;
    let all = library(&[app("notes")], &[small("small"), many_files("large")]);
    for _ in 0..3 {
        save(&mut main, all.clone());
    }
    member.link.shared = main.link.shared.clone();
    write_link(&member.files, &member.link, member.kind).unwrap();
    let (mut member, task) = member.owner(None).unwrap();
    // The main's key signs what an older version of it would: its own list, always included.
    let own = main.identity.as_ref().unwrap();
    let position = main.link.setup().unwrap().position.clone();
    let mut shared = main.link.shared.clone();
    shared.retain(|kind, _| kind.published());
    let mut sent = |sequence: u64, value: Value, zone: (u64, &str)| {
        let entry = |sequence, value| Entry {
            sequence,
            value,
            offline_edits: None,
        };
        shared.insert(KIND, entry(sequence, value));
        shared.insert(SharedKind::SetupTimeZone, entry(zone.0, json!(zone.1)));
        let body = json!({"id": position.id, "epoch": position.epoch, "replica": shared});
        let signed =
            documents::sign(&own.seed, Kind::SetupShared, position.epoch, object(body)).unwrap();
        documents::verify(signed).unwrap()
    };
    let held = |member: &Owner| -> Installations {
        serde_json::from_value(member.link.value(KIND).unwrap().clone()).unwrap()
    };

    // Its list is behind, then disagrees at the same revision. Settings keep arriving.
    let without = library(&[app("notes")], &[small("small")]);
    for (sequence, zone) in [(2, (1, "UTC")), (3, (2, "Europe/Istanbul"))] {
        member
            .take_from_main(sent(sequence, without.clone(), zone))
            .await
            .unwrap();
        assert_eq!(
            member.link.value(SharedKind::SetupTimeZone),
            Some(&json!(zone.1))
        );
        assert_eq!(skills(&held(&member)), ["small", "large"]);
    }

    // Its own changes are taken. What it never knew isn't a removal.
    let changed = library(&[app("notes"), app("mail")], &[small("second")]);
    member
        .take_from_main(sent(4, changed, (2, "Europe/Istanbul")))
        .await
        .unwrap();
    let state = held(&member);
    assert_eq!(apps(&state), ["notes", "mail"]);
    assert_eq!(skills(&state), ["second", "large"]);

    // A removal that was asked for still goes through.
    let mut removed = library(&[app("notes")], &[small("second")]);
    removed["removedSkills"] =
        json!([{"name": "large", "key": "00000000-0000-4000-8000-000000000000"}]);
    member
        .take_from_main(sent(5, removed, (2, "Europe/Istanbul")))
        .await
        .unwrap();
    let state = held(&member);
    assert_eq!(skills(&state), ["second"]);
    assert!(removal_for(&state, "large").is_some());
    task.abort();
}

#[tokio::test]
async fn a_computer_gets_the_skills_it_lacks_once_it_can_read_them() {
    let root = tempfile::tempdir().unwrap();
    let (mut main, mut member) = pair(root.path()).await;
    save(&mut main, library(&[app("notes")], &[small("small")]));
    let old = older(&member, &main);
    let all = library(&[app("notes")], &[small("small"), many_files("large")]);
    save(&mut main, all.clone());
    let (main, main_task) = main.owner(None).unwrap();
    let host = main
        .host(&member.identity.as_ref().unwrap().public)
        .unwrap();
    let old = released::take_replica(&old, main.signed_replica(&host, None).unwrap()).unwrap();
    assert_eq!(skills(&released::library(&old).unwrap()), ["small"]);

    // The lead never goes to a computer that hasn't said it reads larger skills, nor to one
    // that does and still lacks some.
    let says = |message: Value| main.link.marketplace_peer_sequence(&message);
    assert!(!main.link.marketplace_ready(None), "away, or not heard from");
    assert!(
        !main
            .link
            .marketplace_ready(says(json!({"marketplaceSequence": 2})))
    );

    // It updates, with the list the older version left.
    member.link.shared = old.shared.clone();
    write_link(&member.files, &member.link, member.kind).unwrap();
    let (mut member, member_task) = member.owner(None).unwrap();
    let available = |member: &Owner| {
        says(json!({
            "marketplaceSequence": member.link.marketplace_reported(), "largeSkills": true
        }))
    };
    assert_eq!(available(&member), Some(1));
    assert!(!main.link.marketplace_ready(available(&member)));
    // The whole list, then the ordinary copy that may be passed on.
    for sequence in [available(&member), None] {
        let replica = main.signed_replica(&host, sequence).unwrap();
        member
            .take_from_main(documents::verify(replica).unwrap())
            .await
            .unwrap();
        assert_eq!(member.link.value(KIND), Some(&all));
    }
    assert!(main.link.marketplace_ready(available(&member)));
    let passed_on = document::cached(&member.link, Kind::SetupShared).unwrap();
    assert!(!document::carries_large_skills(&passed_on));
    main_task.abort();
    member_task.abort();
}

#[tokio::test]
async fn skills_kept_under_an_older_main_are_the_setups_once_their_computer_leads() {
    let root = tempfile::tempdir().unwrap();
    let (mut main, _member) = pair(root.path()).await;
    let all = library(&[app("notes")], &[small("small"), many_files("large")]);
    save(&mut main, all);
    let link = &mut main.link;
    let changed = library(&[app("mail")], &[small("small")]);
    let entry = Entry {
        sequence: 2,
        value: changed,
        offline_edits: None,
    };
    let mut given = Shared::from([(KIND, entry)]);
    let kept = link.take_marketplace(&mut given, false).unwrap();
    assert_eq!(kept, ["large"]);
    link.shared.extend(given);
    link.note_kept_skills(kept);

    let own = main.identity.as_ref().unwrap();
    assert!(link.share_kept_skills(own).unwrap());
    let state: Installations = serde_json::from_value(link.value(KIND).unwrap().clone()).unwrap();
    assert_eq!(apps(&state), ["mail"]);
    assert_eq!(skills(&state), ["small", "large"]);
    assert_eq!(
        link.marketplace_sequence(),
        3,
        "members with the same list without it take the new one"
    );
    assert!(!link.share_kept_skills(own).unwrap());
}

// An installer has the signed roster and tip hash, but no pages yet. Its first
// ordinary replica is already newer than the checkpoint and lacks old outcomes.
#[tokio::test]
async fn an_enrolling_computer_keeps_unfamiliar_setup_history_and_the_latest_value() {
    let root = tempfile::tempdir().unwrap();
    let (main, mut member) = pair(root.path()).await;
    let signer = main.identity.as_ref().unwrap();
    let mut position = main.link.setup().unwrap().position.clone();
    position.epoch = 2;
    let signed = |kind, n, body| {
        let envelope = documents::sign(&signer.seed, kind, n, object(body)).unwrap();
        documents::verify(envelope).unwrap()
    };
    let operation = "x".repeat(22);
    let outcome = json!({
        "kind": "setupMergeDenials", "epoch": 1, "sequence": 1, "baseRevision": 0,
        "proposal": "original", "status": "committed", "later": [true, null, {"id": 3}]
    });
    let pending_id = "p".repeat(22);
    let pending = json!({
        "kind": "membershipAndAccess", "epoch": 1, "sequence": 1, "baseRevision": 0,
        "proposal": "new", "status": "pendingReview", "review": {"due": null}
    });
    let opaque_id = "o".repeat(22);
    let opaque = json!({"kind": "setupLater", "result": ["unversioned"]});
    let page = signed(
        Kind::SetupCheckpoint,
        1,
        json!({
            "archive": true, "id": position.id, "outcomes": {
                (operation.clone()): outcome, (pending_id.clone()): pending, (opaque_id.clone()): opaque
            }
        }),
    );
    let mut shared = json!(main.link.shared);
    shared["setupMergeDenials"] = json!({"sequence": 1, "value": "old"});
    shared["setupMergeAuthorities"] = json!({"sequence": 1, "value": 42, "added": null});
    shared["setupLater"] = json!({"data": "no sequence or value"});
    let manifest = signed(
        Kind::SetupCheckpoint,
        2,
        json!({
            "id": position.id, "shared": shared, "archives": [checkpoint::reference(&page)]
        }),
    );
    let tip = signed(
        Kind::Leadership,
        2,
        json!({
            "setup": position, "relayTerm": 2, "checkpoint": checkpoint::reference(&manifest)
        }),
    );
    let setup = member.link.setup.as_mut().unwrap();
    setup.position = position.clone();
    setup
        .extra
        .insert("leadershipHash".into(), json!(tip.digest()));
    write_link(&member.files, &member.link, member.kind).unwrap();
    let (mut member, task) = member.owner(None).unwrap();
    let latest = json!({"sequence": 2, "value": "new", "added": {"x": [1, 2]}});
    let mut replica = json!(main.link.shared);
    replica["setupMergeDenials"] = latest.clone();
    let replica = signed(
        Kind::SetupShared,
        2,
        json!({
            "id": position.id, "epoch": 2, "replica": replica
        }),
    );
    member
        .receive_docs(
            signer.key,
            &signer.public,
            &json!({
                "give": [replica.envelope, manifest.envelope, page.envelope, tip.envelope]
            }),
        )
        .await
        .unwrap();
    drop(member);
    task.abort();

    let reopened =
        crate::SetupRuntime::prepare(&root.path().join("member"), "Desk".into(), false, None)
            .await
            .unwrap();
    let cached = document::cached(&reopened.link, Kind::SetupShared).unwrap();
    assert_eq!(cached.envelope, replica.envelope);
    let forwarded = checkpoint::packet(&reopened.files, &reopened.link.leadership[&2]).unwrap();
    assert_eq!(forwarded, [manifest.envelope, page.envelope, tip.envelope]);
    let own = reopened.identity.as_ref().unwrap();
    position.epoch = 3;
    position.primary = own.public.clone();
    let next = checkpoint::build(
        &reopened.files,
        own,
        position.clone(),
        Some(signer.public.clone()),
        3,
        &reopened.link,
    )
    .unwrap();
    let (values, outcomes) = checkpoint::resolve(
        &reopened.files,
        &next,
        &checkpoint::certificate(&next).unwrap(),
    )
    .unwrap();
    assert_eq!(json!(values)["setupMergeDenials"], latest);
    assert_eq!(
        json!(values)["setupMergeAuthorities"],
        shared["setupMergeAuthorities"]
    );
    assert_eq!(json!(outcomes)[&operation], outcome);
    assert_eq!(json!(values)["setupLater"], shared["setupLater"]);
    assert_eq!(json!(outcomes)[&pending_id], pending);
    assert_eq!(json!(outcomes)[&opaque_id], opaque);
    assert!(outcomes[&pending_id].known().is_none());
    let mut promoted = reopened.link;
    promoted.setup = Some(new_setup(position, own.sign.clone(), Role::Primary));
    for id in [operation, pending_id, opaque_id] {
        assert!(matches!(
            promoted.put(own, SharedKind::SetupTimeZone, json!("UTC"), None, Some(id)),
            Err(Error::Conflict)
        ));
    }
}
